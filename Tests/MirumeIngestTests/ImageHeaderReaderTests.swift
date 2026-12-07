import CoreGraphics
import Foundation
import ImageIO
import Testing
import UniformTypeIdentifiers
import MirumeCore
@testable import MirumeIngest

@Suite("Pass B — stills")
struct ImageHeaderReaderTests {

    /// Writes a real JPEG with real EXIF, so the reader is exercised through
    /// Image I/O rather than against a hand-made dictionary.
    static func writeJPEG(
        to url: URL,
        pixels: Int,
        dateTimeOriginal: String? = "2024:06:15 14:23:07",
        offset: String? = "+02:00",
        make: String? = "SONY",
        model: String? = "ILCE-7M4"
    ) throws {
        let context = try #require(CGContext(
            data: nil, width: pixels, height: pixels, bitsPerComponent: 8, bytesPerRow: 0,
            space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue
        ))
        // Noise rather than a flat fill: a flat image compresses to almost
        // nothing, and the point of the large fixture is that the file is big
        // enough for a bounded read to be meaningfully smaller than all of it.
        for y in stride(from: 0, to: pixels, by: 2) {
            for x in stride(from: 0, to: pixels, by: 2) {
                context.setFillColor(
                    red: Double((x &* 7 &+ y) % 255) / 255,
                    green: Double((y &* 13 &+ x) % 255) / 255,
                    blue: Double((x ^ y) % 255) / 255, alpha: 1
                )
                context.fill(CGRect(x: x, y: y, width: 2, height: 2))
            }
        }
        let image = try #require(context.makeImage())

        var exif: [CFString: Any] = [:]
        if let dateTimeOriginal { exif[kCGImagePropertyExifDateTimeOriginal] = dateTimeOriginal }
        if let offset { exif[kCGImagePropertyExifOffsetTimeOriginal] = offset }
        exif[kCGImagePropertyExifISOSpeedRatings] = [400]
        exif[kCGImagePropertyExifFNumber] = 2.8

        var tiff: [CFString: Any] = [:]
        if let make { tiff[kCGImagePropertyTIFFMake] = make }
        if let model { tiff[kCGImagePropertyTIFFModel] = model }

        let properties: [CFString: Any] = [
            kCGImagePropertyExifDictionary: exif,
            kCGImagePropertyTIFFDictionary: tiff,
            kCGImagePropertyOrientation: 6,
            kCGImageDestinationLossyCompressionQuality: 1.0,
        ]

        let destination = try #require(CGImageDestinationCreateWithURL(
            url as CFURL, UTType.jpeg.identifier as CFString, 1, nil
        ))
        CGImageDestinationAddImage(destination, image, properties as CFDictionary)
        #expect(CGImageDestinationFinalize(destination))
    }

    @Test("Reads capture date, offset, camera and shooting parameters")
    func readsMetadata() throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        let url = tree.root.appendingPathComponent("DSC00001.JPG")
        try Self.writeJPEG(to: url, pixels: 64)

        let outcome = try ImageHeaderReader().read(url: url)
        let metadata = outcome.metadata
        #expect(metadata.cameraMake == "SONY")
        #expect(metadata.cameraModel == "ILCE-7M4")
        #expect(metadata.orientation == 6)
        #expect(metadata.iso == 400)
        #expect(metadata.pixelWidth == 64)

        let capture = try #require(metadata.captureDate)
        #expect(capture.source == .exifOriginal)
        #expect(capture.utcOffsetSeconds == 7200)
        #expect(!capture.isProvisional)
    }

    /// The property the whole pass exists for. A large file must not be read in
    /// full to get its date — over a 12 MB/s link that difference is the whole
    /// budget.
    @Test("A large file is read from a bounded prefix, not in full")
    func readIsBounded() throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        let url = tree.root.appendingPathComponent("big.JPG")
        try Self.writeJPEG(to: url, pixels: 2400)

        let size = try #require(
            (try? url.resourceValues(forKeys: [.fileSizeKey]))?.fileSize
        )
        #expect(size > 2 * 1024 * 1024, "fixture is too small to prove anything")

        let outcome = try ImageHeaderReader().read(url: url)
        #expect(outcome.metadata.captureDate?.source == .exifOriginal)
        #expect(!outcome.usedFullURLFallback)
        #expect(outcome.bytesRead <= ImageHeaderReader.prefixLadder.last!)
        #expect(outcome.bytesRead < size)
    }

    /// EXIF-less files are ordinary — exports, screenshots, scans. They must
    /// keep the filesystem date rather than landing in the grid with no date at
    /// all.
    @Test("A file with no EXIF falls back to the filesystem date")
    func fallsBackToFilesystemDate() throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        let url = tree.root.appendingPathComponent("export.JPG")
        try Self.writeJPEG(to: url, pixels: 32, dateTimeOriginal: nil, offset: nil, make: nil, model: nil)

        let filesystemDate = Date(timeIntervalSince1970: 1_700_000_000)
        let outcome = try ImageHeaderReader().read(url: url, filesystemDate: filesystemDate)
        let capture = try #require(outcome.metadata.captureDate)
        #expect(capture.source == .filesystemModification)
        #expect(capture.date == filesystemDate)
        #expect(capture.isProvisional)
    }

    @Test("A truncated or corrupt file fails without throwing away the sort key")
    func corruptFile() throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        let url = tree.root.appendingPathComponent("corrupt.JPG")
        try Data(repeating: 0xFF, count: 40_000).write(to: url)

        let filesystemDate = Date(timeIntervalSince1970: 1_600_000_000)
        let outcome = try ImageHeaderReader().read(url: url, filesystemDate: filesystemDate)
        #expect(outcome.metadata.captureDate?.source == .filesystemModification)
    }

    @Test("Reading never modifies the file")
    func readingIsReadOnly() throws {
        let tree = try FixtureTree()
        defer { tree.cleanUp() }
        try Self.writeJPEG(to: tree.root.appendingPathComponent("a.JPG"), pixels: 128)

        let before = tree.snapshot()
        _ = try ImageHeaderReader().read(url: tree.root.appendingPathComponent("a.JPG"))
        let after = tree.snapshot()
        #expect(before.count == after.count)
        for (path, original) in before {
            #expect(after[path]?.size == original.size)
            #expect(after[path]?.modified == original.modified, "mtime changed for \(path)")
        }
    }
}
