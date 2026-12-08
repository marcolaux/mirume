import Foundation
import ImageIO
import MirumeCore

/// Pass B for stills: pull EXIF out of a bounded prefix of the file rather than
/// the whole thing.
///
/// A 45 MP RAW is 60–90 MB and its EXIF sits in the first fraction of it. Over a
/// 12 MB/s link, reading whole files for 10,000 stills is hours; reading 256 KB
/// each is minutes, and most files answer from the first read.
public struct ImageHeaderReader: Sendable {
    /// Where the ladder starts. Large enough that virtually every JPEG, HEIC and
    /// most RAWs answer on the first read, small enough to be one or two round
    /// trips.
    public static let initialPrefix = 256 * 1024
    /// Each rung doubles. Beyond 1 MB it is cheaper to stop guessing and let
    /// Image I/O demand-page the URL itself.
    public static let prefixLadder = [256 * 1024, 512 * 1024, 1024 * 1024]

    public var allowsFullURLFallback: Bool

    /// Some formats keep their metadata at the *end* of the file — a CR3 is a
    /// QuickTime container and its `moov` atom can sit past the image data — so
    /// a prefix will never contain it however far it grows. Those get one read
    /// of the URL, where Image I/O can seek.
    public init(allowsFullURLFallback: Bool = true) {
        self.allowsFullURLFallback = allowsFullURLFallback
    }

    public struct Outcome: Sendable {
        public var metadata: FileMetadata
        /// Bytes actually read. The number the NAS cares about.
        public var bytesRead: Int
        public var usedFullURLFallback: Bool
        public var prefixSizeUsed: Int?
    }

    public func read(url: URL, filesystemDate: Date? = nil) throws -> Outcome {
        var bytesRead = 0
        var properties: [CFString: Any]?
        var xmpMetadata: CGImageMetadata?
        var prefixUsed: Int?

        if let handle = try? FileHandle(forReadingFrom: url) {
            defer { try? handle.close() }
            let source = CGImageSourceCreateIncremental(nil)
            var buffer = Data()
            var reachedEndOfFile = false

            for target in Self.prefixLadder {
                try Task.checkCancellation()
                guard buffer.count < target else { continue }
                let wanted = target - buffer.count
                let chunk = try handle.read(upToCount: wanted) ?? Data()
                buffer.append(chunk)
                bytesRead += chunk.count
                if chunk.count < wanted { reachedEndOfFile = true }

                // `false` — the source is told the data is still growing, which
                // is what lets it parse a partial file without erroring.
                CGImageSourceUpdateData(source, buffer as CFData, reachedEndOfFile)
                if let candidate = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any] {
                    if Self.isSufficient(candidate) {
                        properties = candidate
                        xmpMetadata = CGImageSourceCopyMetadataAtIndex(source, 0, nil)
                        prefixUsed = buffer.count
                        break
                    }
                    // A JPEG or PNG parsed as far as its frame header without
                    // an EXIF block will never produce one: the APP1 segment
                    // precedes the image data, and PNG's `eXIf` chunk precedes
                    // `IDAT`. Climbing the ladder — another two reads and a
                    // megabyte — and then opening the URL a fourth time bought
                    // nothing for every export, screenshot and scan in a
                    // library. Keep what was parsed and stop.
                    if Self.cannotGainEXIF(candidate, type: CGImageSourceGetType(source)) {
                        properties = candidate
                        xmpMetadata = CGImageSourceCopyMetadataAtIndex(source, 0, nil)
                        prefixUsed = buffer.count
                        break
                    }
                }
                if reachedEndOfFile { break }
            }
        }

        var usedFallback = false
        if properties == nil, allowsFullURLFallback {
            try Task.checkCancellation()
            if let source = CGImageSourceCreateWithURL(url as CFURL, [
                kCGImageSourceShouldCache: false,
            ] as CFDictionary) {
                properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any]
                xmpMetadata = CGImageSourceCopyMetadataAtIndex(source, 0, nil)
                usedFallback = true
            }
        }

        var metadata = Self.metadata(from: properties ?? [:], xmp: xmpMetadata)
        // Very common, and not a failure: plenty of stills carry no EXIF at all
        // (exports, screenshots, scans). The filesystem date already sorted them
        // correctly, so we keep it rather than leaving the row dateless.
        if metadata.captureDate == nil, let filesystemDate {
            metadata.captureDate = CaptureDate(date: filesystemDate, source: .filesystemModification)
        }

        return Outcome(
            metadata: metadata, bytesRead: bytesRead,
            usedFullURLFallback: usedFallback, prefixSizeUsed: prefixUsed
        )
    }

    /// Formats whose EXIF, if present, must already have been seen by the
    /// time pixel dimensions are known. RAW containers and HEIF are excluded:
    /// a TIFF IFD or an HEIF item can sit anywhere in the file.
    static func cannotGainEXIF(_ properties: [CFString: Any], type: CFString?) -> Bool {
        guard properties[kCGImagePropertyPixelWidth] != nil,
              let type = type as String?
        else { return false }
        return type == "public.jpeg" || type == "public.png"
    }

    /// Whether the properties we got back are worth stopping for.
    ///
    /// Image I/O will happily return pixel dimensions from a few hundred bytes
    /// of header while the EXIF block is still further in, so "did it return
    /// anything" is the wrong test — it would stop at the first rung and report
    /// no capture date for the entire library.
    static func isSufficient(_ properties: [CFString: Any]) -> Bool {
        guard let exif = properties[kCGImagePropertyExifDictionary] as? [CFString: Any] else {
            return false
        }
        return exif[kCGImagePropertyExifDateTimeOriginal] != nil
            || exif[kCGImagePropertyExifDateTimeDigitized] != nil
    }

    private static let xmpNamespace = "http://ns.adobe.com/xap/1.0/"

    static func metadata(from properties: [CFString: Any], xmp: CGImageMetadata? = nil) -> FileMetadata {
        var metadata = FileMetadata()
        let exif = properties[kCGImagePropertyExifDictionary] as? [CFString: Any] ?? [:]
        let tiff = properties[kCGImagePropertyTIFFDictionary] as? [CFString: Any] ?? [:]

        if let original = exif[kCGImagePropertyExifDateTimeOriginal] as? String {
            metadata.captureDate = EXIFDateParsing.captureDate(
                dateTimeOriginal: original,
                // Without this, merging two bodies set to different zones drifts
                // the timeline by hours — the exact failure the plan calls out.
                offsetTimeOriginal: exif[kCGImagePropertyExifOffsetTimeOriginal] as? String
            )
        }
        if metadata.captureDate == nil,
           let digitized = exif[kCGImagePropertyExifDateTimeDigitized] as? String {
            metadata.captureDate = EXIFDateParsing.captureDate(
                dateTimeOriginal: digitized,
                offsetTimeOriginal: exif[kCGImagePropertyExifOffsetTimeDigitized] as? String
            )
        }

        metadata.cameraMake = (tiff[kCGImagePropertyTIFFMake] as? String)?
            .trimmingCharacters(in: .whitespacesAndNewlines)
        metadata.cameraModel = (tiff[kCGImagePropertyTIFFModel] as? String)?
            .trimmingCharacters(in: .whitespacesAndNewlines)
        metadata.lensModel = exif[kCGImagePropertyExifLensModel] as? String

        metadata.pixelWidth = properties[kCGImagePropertyPixelWidth] as? Int
        metadata.pixelHeight = properties[kCGImagePropertyPixelHeight] as? Int
        metadata.orientation = properties[kCGImagePropertyOrientation] as? Int
            ?? tiff[kCGImagePropertyTIFFOrientation] as? Int

        metadata.iso = (exif[kCGImagePropertyExifISOSpeedRatings] as? [Int])?.first
        metadata.exposureTimeSeconds = exif[kCGImagePropertyExifExposureTime] as? Double
        metadata.fNumber = exif[kCGImagePropertyExifFNumber] as? Double
        metadata.focalLengthMM = exif[kCGImagePropertyExifFocalLength] as? Double

        if let xmp {
            CGImageMetadataEnumerateTagsUsingBlock(xmp, nil, nil) { _, tag in
                guard (CGImageMetadataTagCopyNamespace(tag) as String?) == xmpNamespace,
                      let name = CGImageMetadataTagCopyName(tag) as String? else { return true }
                if name == "Rating" {
                    if let str = CGImageMetadataTagCopyValue(tag) as? String,
                       let parsed = Int(str.trimmingCharacters(in: .whitespacesAndNewlines)),
                       (-1...5).contains(parsed) {
                        metadata.externalRating = parsed
                    } else if let num = CGImageMetadataTagCopyValue(tag) as? NSNumber {
                        let parsed = num.intValue
                        if (-1...5).contains(parsed) { metadata.externalRating = parsed }
                    }
                } else if name == "Label", let raw = CGImageMetadataTagCopyValue(tag) as? String {
                    let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
                    if !trimmed.isEmpty {
                        metadata.externalLabel = ColorLabel(xmpLabel: trimmed)?.xmpName ?? trimmed
                    }
                }
                return true
            }
        }
        return metadata
    }
}
