import Testing
import AVFoundation
import CoreMedia
import Foundation
import MirumeCore
import MirumeDB
import MirumeIngest
@testable import MirumeCoordinator

/// A folder holding one clip, tagged the way a log camera tags one.
private struct ClipFixture: ~Copyable {
    let root: URL
    let libraryDir: URL

    init() throws {
        let base = URL(fileURLWithPath: NSTemporaryDirectory())
            .appendingPathComponent("mirume-log-\(UUID().uuidString)")
        root = base.appendingPathComponent("Shoot")
        libraryDir = base.appendingPathComponent("Library")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: libraryDir, withIntermediateDirectories: true)
    }

    deinit { try? FileManager.default.removeItem(at: root.deletingLastPathComponent()) }

    /// Wide primaries on a 709 transfer function, plus a make — the tagging that
    /// makes a clip a log candidate. 8-bit H.264, so the conclusion is a
    /// low-confidence guess rather than something that would be applied.
    func writeClip(named name: String, make: String, wideGamut: Bool = true) async throws -> URL {
        let url = root.appendingPathComponent(name)
        let writer = try AVAssetWriter(outputURL: url, fileType: .mov)

        var settings: [String: Any] = [
            AVVideoCodecKey: AVVideoCodecType.h264,
            AVVideoWidthKey: 64,
            AVVideoHeightKey: 64,
        ]
        if wideGamut {
            settings[AVVideoColorPropertiesKey] = [
                AVVideoColorPrimariesKey: AVVideoColorPrimaries_ITU_R_2020,
                AVVideoTransferFunctionKey: AVVideoTransferFunction_ITU_R_709_2,
                AVVideoYCbCrMatrixKey: AVVideoYCbCrMatrix_ITU_R_2020,
            ]
        }

        let input = AVAssetWriterInput(mediaType: .video, outputSettings: settings)
        let adaptor = AVAssetWriterInputPixelBufferAdaptor(
            assetWriterInput: input,
            sourcePixelBufferAttributes: [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA]
        )

        let makeItem = AVMutableMetadataItem()
        makeItem.identifier = .quickTimeMetadataMake
        makeItem.value = make as NSString
        writer.metadata = [makeItem]
        writer.add(input)
        writer.startWriting()
        writer.startSession(atSourceTime: .zero)

        for frame in 0..<4 {
            guard let pool = adaptor.pixelBufferPool else { break }
            var buffer: CVPixelBuffer?
            CVPixelBufferPoolCreatePixelBuffer(nil, pool, &buffer)
            guard let buffer else { break }
            CVPixelBufferLockBaseAddress(buffer, [])
            if let base = CVPixelBufferGetBaseAddress(buffer) {
                memset(base, 110, CVPixelBufferGetBytesPerRow(buffer) * CVPixelBufferGetHeight(buffer))
            }
            CVPixelBufferUnlockBaseAddress(buffer, [])
            while !input.isReadyForMoreMediaData { try await Task.sleep(for: .milliseconds(5)) }
            adaptor.append(buffer, withPresentationTime: CMTime(value: CMTimeValue(frame), timescale: 12))
        }

        input.markAsFinished()
        await writer.finishWriting()
        return url
    }
}

private func makeLibrary(_ dir: URL) throws -> LibraryDatabase {
    let location = DatabaseLocation(directory: dir)
    try location.prepare()
    return try LibraryDatabase(location: location)
}

@Suite("A scan draws its own log conclusions", .serialized)
struct ScanLogAssessmentTests {
    /// The join every layer of this feature depends on and none of them can
    /// prove alone.
    ///
    /// Pass B produces colour evidence, `LogDetector` has the rules, and the
    /// library stores conclusions — and for a while all three existed while
    /// nothing called the middle one. Nothing went red: the suite stayed green
    /// and every Sony and Panasonic clip would simply have been re-examined on
    /// every launch, forever. That is what this test is for.
    @Test("Pass B's evidence becomes a stored conclusion")
    func scanStoresAnAssessment() async throws {
        let fixture = try ClipFixture()
        _ = try await fixture.writeClip(named: "C0001.mov", make: "Panasonic")

        let library = try makeLibrary(fixture.libraryDir)
        let coordinator = ScanCoordinator(library: library)
        for await _ in await coordinator.ingest([fixture.root]) {}

        let items = try await library.items(GridQuery())
        let clip = try #require(items.first { $0.kind == .video })

        let assessment = try #require(try await library.logAssessment(for: clip.fileID))
        #expect(assessment.profile == .panasonicVLog)
        // 8-bit, so the colr mismatch is a guess worth offering rather than
        // applying — and `origin` records that a machine drew it, which is what
        // lets a later user choice outrank it.
        #expect(assessment.confidence == .low)
        #expect(assessment.origin == .heuristic)
        #expect(!assessment.isUserSpecified)
    }

    @Test("Ordinary footage is not given a conclusion it has not earned")
    func plainClipStoresNothing() async throws {
        let fixture = try ClipFixture()
        _ = try await fixture.writeClip(named: "C0002.mov", make: "Panasonic", wideGamut: false)

        let library = try makeLibrary(fixture.libraryDir)
        let coordinator = ScanCoordinator(library: library)
        for await _ in await coordinator.ingest([fixture.root]) {}

        let items = try await library.items(GridQuery())
        let clip = try #require(items.first { $0.kind == .video })

        // No mismatch, no tag, no sidecar: the scan reached no conclusion, and
        // an absent row is the honest record of that. Storing `.notLog` here
        // would be the guess this whole design refuses — plain 709 tagging is
        // exactly what a mis-tagged log clip looks like.
        #expect(try await library.logAssessment(for: clip.fileID) == nil)
    }

    @Test("Sony's sidecar is found in what the scan already listed")
    func sidecarComesFromTheListing() async throws {
        let fixture = try ClipFixture()
        // A make string we deliberately do not recognise. The vendor-gated probe
        // cannot help here — only the directory listing can — so this fails if
        // the sidecar index is keyed wrongly, which is otherwise invisible:
        // the probe would still find it for anything actually tagged "Sony".
        _ = try await fixture.writeClip(named: "C0001.mov", make: "ILME-FX3")
        try #"<VideoFrame captureGammaEquation="s-log3-cine"/>"#
            .write(to: fixture.root.appendingPathComponent("C0001M01.XML"),
                   atomically: true, encoding: .utf8)

        let library = try makeLibrary(fixture.libraryDir)
        let coordinator = ScanCoordinator(library: library)
        for await _ in await coordinator.ingest([fixture.root]) {}

        let items = try await library.items(GridQuery())
        let clip = try #require(items.first { $0.kind == .video })
        let assessment = try #require(try await library.logAssessment(for: clip.fileID))

        // The camera stated its gamma, so this outranks the colr heuristic that
        // would otherwise have guessed S-Log3 with the plain gamut.
        #expect(assessment.profile == .sonySLog3Cine)
        #expect(assessment.confidence == .high)
        #expect(assessment.origin == .vendorSidecar)
    }

    @Test("A sidecar saying Rec.709 stores the negative, not a guess")
    func sidecarNegativeIsStored() async throws {
        let fixture = try ClipFixture()
        _ = try await fixture.writeClip(named: "C0002.mov", make: "ILME-FX3")
        try #"<VideoFrame captureGammaEquation="rec709"/>"#
            .write(to: fixture.root.appendingPathComponent("C0002M01.XML"),
                   atomically: true, encoding: .utf8)

        let library = try makeLibrary(fixture.libraryDir)
        let coordinator = ScanCoordinator(library: library)
        for await _ in await coordinator.ingest([fixture.root]) {}

        let items = try await library.items(GridQuery())
        let clip = try #require(items.first { $0.kind == .video })
        let assessment = try #require(try await library.logAssessment(for: clip.fileID))

        // Wide primaries on a 709 transfer — everything the heuristic wants —
        // and the camera says it shot Rec.709. Stored as a conclusion, so the
        // clip is never examined again.
        #expect(assessment.profile == nil)
        #expect(assessment.origin == .vendorSidecar)
    }

    @Test("A still is never given a gamma at all")
    func stillsAreUntouched() async throws {
        let fixture = try ClipFixture()
        let still = fixture.root.appendingPathComponent("IMG_0001.jpg")
        try Data([0xFF, 0xD8, 0xFF, 0xE0]).write(to: still)

        let library = try makeLibrary(fixture.libraryDir)
        let coordinator = ScanCoordinator(library: library)
        for await _ in await coordinator.ingest([fixture.root]) {}

        for item in try await library.items(GridQuery()) {
            #expect(try await library.logAssessment(for: item.fileID) == nil)
        }
    }
}
