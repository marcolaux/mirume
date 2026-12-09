import Foundation
import MirumeCore

/// Pure aggregation of a multi-item selection for the Finder-style right Info
/// sidebar. Lives in `MirumeDevelop` so every aggregation rule — deduplicating
/// virtual-copy byte counts, merging homogeneous vs mixed metadata, ranges,
/// video duration sums, and rating/color-label states — is unit-tested under
/// `swift test`.
public struct SelectionSummary: Equatable, Sendable {

    /// One selected item's lightweight fields needed for summarization.
    public struct Item: Equatable, Sendable {
        public var assetID: AssetID
        public var fileID: FileID
        public var isVirtualCopy: Bool
        public var kind: MediaKind
        public var size: Int64
        public var captureDate: Date?
        public var cameraMake: String?
        public var cameraModel: String?
        public var pixelWidth: Int?
        public var pixelHeight: Int?
        public var durationSeconds: Double?
        public var folderPath: String
        public var isMissing: Bool
        public var rating: Rating
        public var isImmichArchived: Bool
        public var isImmichFavorite: Bool

        public init(
            assetID: AssetID,
            fileID: FileID,
            isVirtualCopy: Bool = false,
            kind: MediaKind,
            size: Int64,
            captureDate: Date? = nil,
            cameraMake: String? = nil,
            cameraModel: String? = nil,
            pixelWidth: Int? = nil,
            pixelHeight: Int? = nil,
            durationSeconds: Double? = nil,
            folderPath: String,
            isMissing: Bool = false,
            rating: Rating = Rating(),
            isImmichArchived: Bool = false,
            isImmichFavorite: Bool = false
        ) {
            self.assetID = assetID
            self.fileID = fileID
            self.isVirtualCopy = isVirtualCopy
            self.kind = kind
            self.size = size
            self.captureDate = captureDate
            self.cameraMake = cameraMake
            self.cameraModel = cameraModel
            self.pixelWidth = pixelWidth
            self.pixelHeight = pixelHeight
            self.durationSeconds = durationSeconds
            self.folderPath = folderPath
            self.isMissing = isMissing
            self.rating = rating
            self.isImmichArchived = isImmichArchived
            self.isImmichFavorite = isImmichFavorite
        }
    }

    /// A discrete value aggregated across selected items.
    public enum AggregatedValue<T: Hashable & Sendable>: Equatable, Sendable {
        case none
        case single(T)
        /// Unique non-empty values in deterministic order (most frequent first,
        /// then tie-broken by first appearance).
        case multiple([T])

        public var isEmpty: Bool {
            if case .none = self { return true }
            return false
        }
    }

    /// A numeric min…max span across selected items (`min == max` means uniform).
    public struct NumericRange<T: Comparable & Equatable & Sendable>: Equatable, Sendable {
        public var lower: T
        public var upper: T

        public var isSingle: Bool { lower == upper }

        public init(lower: T, upper: T) {
            self.lower = lower
            self.upper = upper
        }
    }

    public struct PixelDimensions: Hashable, Sendable {
        public var width: Int
        public var height: Int

        public init(width: Int, height: Int) {
            self.width = width
            self.height = height
        }
    }

    /// Combined color-label state across the selection.
    public enum ColorLabelState: Equatable, Sendable {
        /// No selected item has a color label.
        case none
        /// Every selected item has the exact same color label.
        case all(ColorLabel)
        /// At least one item has a label, and either multiple colors are present
        /// or some items are unlabeled. The set holds the distinct labels present.
        case mixed(Set<ColorLabel>)

        public var hasAnyLabel: Bool {
            if case .none = self { return false }
            return true
        }
    }

    /// Combined rating and color-label statistics across the selection.
    public struct RatingAggregate: Equatable, Sendable {
        public var ratedCount: Int
        public var rejectedCount: Int
        public var unratedCount: Int
        /// Min…max stars among items with `stars >= 1` (excludes rejected and unrated).
        public var starRange: NumericRange<Int>?
        public var colorLabelState: ColorLabelState
        /// True when every selected item shares the exact same star count (≥ 1) and none is rejected/unrated.
        public var uniformStars: Int?
        /// True when every selected item is rejected.
        public var allRejected: Bool
    }

    public var count: Int
    public var distinctFileCount: Int
    /// Total bytes across distinct underlying files (virtual copies share their original's bytes).
    public var totalSize: Int64
    public var photoCount: Int
    public var rawCount: Int
    public var videoCount: Int
    public var otherCount: Int
    public var virtualCopyCount: Int
    public var missingCount: Int

    public var captureDateRange: NumericRange<Date>?
    public var cameraMakes: AggregatedValue<String>
    public var cameraModels: AggregatedValue<String>
    public var lenses: AggregatedValue<String>

    public var isoRange: NumericRange<Int>?
    public var shutterRange: NumericRange<Double>?
    public var apertureRange: NumericRange<Double>?
    public var focalLengthRange: NumericRange<Double>?

    public var dimensions: AggregatedValue<PixelDimensions>
    public var megapixelsRange: NumericRange<Double>?
    public var bitDepthRange: NumericRange<Int>?

    public var totalVideoDuration: Double?
    public var frameRateRange: NumericRange<Double>?
    public var codecs: AggregatedValue<String>

    public var folders: AggregatedValue<String>
    public var ratings: RatingAggregate

    public var immichArchivedCount: Int
    public var immichFavoriteCount: Int

    public var hasCameraInfo: Bool {
        !cameraMakes.isEmpty || !cameraModels.isEmpty || !lenses.isEmpty
    }

    public var hasExposureInfo: Bool {
        isoRange != nil || shutterRange != nil || apertureRange != nil || focalLengthRange != nil
    }

    public var hasImageInfo: Bool {
        !dimensions.isEmpty || megapixelsRange != nil || bitDepthRange != nil
    }

    public var hasVideoInfo: Bool {
        videoCount > 0 && (totalVideoDuration != nil || frameRateRange != nil || !codecs.isEmpty)
    }

    /// True when the earliest and latest capture dates fall on the same calendar day.
    public func isSameCaptureDay(in calendar: Calendar = .current) -> Bool {
        guard let range = captureDateRange else { return false }
        return calendar.isDate(range.lower, inSameDayAs: range.upper)
    }

    public static func build(
        from items: [Item],
        metadata: [FileID: FileMetadata] = [:],
        ratingOverrides: [AssetID: Rating] = [:]
    ) -> SelectionSummary {
        var seenFiles: Set<FileID> = []
        seenFiles.reserveCapacity(items.count)
        var totalSize: Int64 = 0

        var photoCount = 0
        var rawCount = 0
        var videoCount = 0
        var otherCount = 0
        var virtualCopyCount = 0
        var missingCount = 0

        var dateAccumulator = RangeAccumulator<Date>()
        var makes = ValueCollector<String>()
        var models = ValueCollector<String>()
        var lenses = ValueCollector<String>()

        var isos = RangeAccumulator<Int>()
        var shutters = RangeAccumulator<Double>()
        var apertures = RangeAccumulator<Double>()
        var focalLengths = RangeAccumulator<Double>()

        var dims = ValueCollector<PixelDimensions>()
        var megapixels = RangeAccumulator<Double>()
        var bitDepths = RangeAccumulator<Int>()

        var videoDurationSum: Double = 0
        var hasVideoDuration = false
        var frameRates = RangeAccumulator<Double>()
        var codecs = ValueCollector<String>()

        var folders = ValueCollector<String>()

        var ratedCount = 0
        var rejectedCount = 0
        var unratedCount = 0
        var starAccumulator = RangeAccumulator<Int>()
        var presentLabels: Set<ColorLabel> = []
        var unlabeledCount = 0

        var immichArchivedCount = 0
        var immichFavoriteCount = 0

        for item in items {
            let isFirstFileOccurrence = seenFiles.insert(item.fileID).inserted
            if isFirstFileOccurrence {
                totalSize += item.size
            }

            switch item.kind {
            case .photo: photoCount += 1
            case .raw: rawCount += 1
            case .video: videoCount += 1
            case .companion, .unsupported: otherCount += 1
            }

            if item.isVirtualCopy { virtualCopyCount += 1 }
            if item.isMissing { missingCount += 1 }
            if item.isImmichArchived { immichArchivedCount += 1 }
            if item.isImmichFavorite { immichFavoriteCount += 1 }

            let meta = metadata[item.fileID]

            if let date = item.captureDate ?? meta?.captureDate?.date {
                dateAccumulator.record(date)
            }

            if let make = trimmed(item.cameraMake ?? meta?.cameraMake) {
                makes.record(make)
            }
            if let model = trimmed(item.cameraModel ?? meta?.cameraModel) {
                models.record(model)
            }
            if let lens = trimmed(meta?.lensModel) {
                lenses.record(lens)
            }

            if let iso = meta?.iso, iso > 0 { isos.record(iso) }
            if let shutter = meta?.exposureTimeSeconds, shutter > 0 { shutters.record(shutter) }
            if let fNumber = meta?.fNumber, fNumber > 0 { apertures.record(fNumber) }
            if let focal = meta?.focalLengthMM, focal > 0 { focalLengths.record(focal) }

            let width = item.pixelWidth ?? meta?.pixelWidth
            let height = item.pixelHeight ?? meta?.pixelHeight
            if let width, let height, width > 0, height > 0 {
                dims.record(PixelDimensions(width: width, height: height))
                megapixels.record(Double(width * height) / 1_000_000)
            }
            if let bits = meta?.bitsPerComponent, bits > 0 {
                bitDepths.record(bits)
            }

            if item.kind == .video {
                // Only add each underlying video file once so a virtual copy
                // doesn't double total runtime.
                if isFirstFileOccurrence, let dur = item.durationSeconds ?? meta?.durationSeconds, dur > 0 {
                    videoDurationSum += dur
                    hasVideoDuration = true
                }
                if let fps = meta?.frameRate, fps > 0 {
                    frameRates.record(fps)
                }
                if let codec = trimmed(meta?.codecFourCC) {
                    codecs.record(codec)
                }
            }

            if !item.folderPath.isEmpty {
                folders.record(item.folderPath)
            }

            let effectiveRating = ratingOverrides[item.assetID] ?? item.rating
            if effectiveRating.isRejected {
                rejectedCount += 1
            } else if let stars = effectiveRating.stars, stars >= 1 {
                ratedCount += 1
                starAccumulator.record(stars)
            } else {
                unratedCount += 1
            }

            if let color = effectiveRating.colorLabel {
                presentLabels.insert(color)
            } else {
                unlabeledCount += 1
            }
        }

        let colorLabelState: ColorLabelState
        if presentLabels.isEmpty {
            colorLabelState = .none
        } else if presentLabels.count == 1, unlabeledCount == 0, let only = presentLabels.first {
            colorLabelState = .all(only)
        } else {
            colorLabelState = .mixed(presentLabels)
        }

        let starRange = starAccumulator.range
        let uniformStars: Int? = if !items.isEmpty,
            ratedCount == items.count,
            let range = starRange,
            range.isSingle
        {
            range.lower
        } else {
            nil
        }

        let allRejected = !items.isEmpty && rejectedCount == items.count

        return SelectionSummary(
            count: items.count,
            distinctFileCount: seenFiles.count,
            totalSize: totalSize,
            photoCount: photoCount,
            rawCount: rawCount,
            videoCount: videoCount,
            otherCount: otherCount,
            virtualCopyCount: virtualCopyCount,
            missingCount: missingCount,
            captureDateRange: dateAccumulator.range,
            cameraMakes: makes.aggregated(),
            cameraModels: models.aggregated(),
            lenses: lenses.aggregated(),
            isoRange: isos.range,
            shutterRange: shutters.range,
            apertureRange: apertures.range,
            focalLengthRange: focalLengths.range,
            dimensions: dims.aggregated(),
            megapixelsRange: megapixels.range,
            bitDepthRange: bitDepths.range,
            totalVideoDuration: hasVideoDuration ? videoDurationSum : nil,
            frameRateRange: frameRates.range,
            codecs: codecs.aggregated(),
            folders: folders.aggregated(),
            ratings: RatingAggregate(
                ratedCount: ratedCount,
                rejectedCount: rejectedCount,
                unratedCount: unratedCount,
                starRange: starRange,
                colorLabelState: colorLabelState,
                uniformStars: uniformStars,
                allRejected: allRejected
            ),
            immichArchivedCount: immichArchivedCount,
            immichFavoriteCount: immichFavoriteCount
        )
    }

    private static func trimmed(_ string: String?) -> String? {
        guard let raw = string?.trimmingCharacters(in: .whitespacesAndNewlines), !raw.isEmpty else {
            return nil
        }
        return raw
    }
}

private struct RangeAccumulator<T: Comparable & Equatable & Sendable> {
    private var lower: T?
    private var upper: T?

    mutating func record(_ value: T) {
        if let currentLower = lower {
            if value < currentLower { lower = value }
        } else {
            lower = value
        }
        if let currentUpper = upper {
            if value > currentUpper { upper = value }
        } else {
            upper = value
        }
    }

    var range: SelectionSummary.NumericRange<T>? {
        guard let lower, let upper else { return nil }
        return SelectionSummary.NumericRange(lower: lower, upper: upper)
    }
}

private struct ValueCollector<T: Hashable & Sendable> {
    private var counts: [T: Int] = [:]
    private var order: [T] = []

    mutating func record(_ value: T) {
        if let existing = counts[value] {
            counts[value] = existing + 1
        } else {
            counts[value] = 1
            order.append(value)
        }
    }

    func aggregated() -> SelectionSummary.AggregatedValue<T> {
        switch order.count {
        case 0:
            return .none
        case 1:
            return .single(order[0])
        default:
            // Most common first, preserving first-seen order on ties.
            let firstIndex = Dictionary(uniqueKeysWithValues: order.enumerated().map { ($0.element, $0.offset) })
            let sorted = order.sorted { lhs, rhs in
                let lc = counts[lhs] ?? 0
                let rc = counts[rhs] ?? 0
                if lc != rc { return lc > rc }
                return (firstIndex[lhs] ?? 0) < (firstIndex[rhs] ?? 0)
            }
            return .multiple(sorted)
        }
    }
}
