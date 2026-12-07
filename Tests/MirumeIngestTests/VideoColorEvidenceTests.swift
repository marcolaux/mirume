import AVFoundation
import Foundation
import Testing
import MirumeCore
@testable import MirumeIngest

/// Pass B's half of Tier 0 log detection: gather the colour facts, decide
/// nothing.
///
/// The division matters more than it looks. The obvious reading of this
/// evidence — "the transfer function says Rec.709, so this is not log" — is
/// wrong on a large fraction of real log footage, because Sony, Panasonic and
/// Canon all tag it that way. So the rule that reads these fields lives in
/// `LogDetector` and has exactly one implementation; Ingest reports what the
/// container states and stops there.
@Suite("Tier 0 colour evidence")
struct VideoColorEvidenceTests {

    /// A tiny clip tagged the way a log camera actually tags one: a Rec.709
    /// transfer function on Rec.2020 primaries.
    static func writeClip(make: String?, tagged: Bool = true) async throws -> URL {
        let url = URL(fileURLWithPath: NSTemporaryDirectory())
            .appending(path: "evidence-\(UUID().uuidString).mov")
        let writer = try AVAssetWriter(outputURL: url, fileType: .mov)

        var settings: [String: any Sendable] = [
            AVVideoCodecKey: AVVideoCodecType.h264,
            AVVideoWidthKey: 32,
            AVVideoHeightKey: 32,
        ]
        if tagged {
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

        if let make {
            let item = AVMutableMetadataItem()
            item.identifier = .quickTimeMetadataMake
            item.value = make as NSString
            writer.metadata = [item]
        }
        writer.add(input)
        writer.startWriting()
        writer.startSession(atSourceTime: .zero)

        for frame in 0..<2 {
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

    @Test("The colr triple and the vendor make are reported as stated")
    func gathersTheStatedFacts() async throws {
        let url = try await Self.writeClip(make: "DJI")
        defer { try? FileManager.default.removeItem(at: url) }

        let outcome = try await VideoMetadataReader().read(url: url)
        let evidence = try #require(outcome.colorEvidence)

        #expect(evidence.transferFunction == (kCMFormatDescriptionTransferFunction_ITU_R_709_2 as String))
        #expect(evidence.colorPrimaries == (kCMFormatDescriptionColorPrimaries_ITU_R_2020 as String))
        #expect(evidence.ycbcrMatrix != nil)

        // The vendor half — make, model and the atoms that name a gamma
        // outright — is not in the format description, so it is the part a
        // reader that only looked there would silently omit.
        #expect(evidence.make == "DJI")
        #expect(evidence.vendor.contains("dji"))
        #expect(evidence.metadataStrings.contains("dji"))
        #expect(!evidence.isEmpty)

        // 8-bit H.264. Bit depth belongs on the evidence and not only on
        // `FileMetadata`, because it is what separates "correct it and badge it"
        // from "offer it": the same colr tagging at 10 bits is medium
        // confidence, at 8 bits it is low.
        #expect(evidence.bitsPerComponent ?? 8 < 10)
    }

    /// A clip with no colour tagging must come back as *absent* facts, never as
    /// a negative finding. Nothing downstream may read a nil transfer function
    /// as "we looked and it is not log" — that distinction is the difference
    /// between re-detecting a clip and permanently mis-marking it.
    @Test("Absent tagging is reported as absence, not as a verdict")
    func absenceIsNotAVerdict() async throws {
        let url = try await Self.writeClip(make: nil, tagged: false)
        defer { try? FileManager.default.removeItem(at: url) }

        let outcome = try await VideoMetadataReader().read(url: url)
        let evidence = try #require(outcome.colorEvidence)

        #expect(evidence.logTransferFunction == nil)
        #expect(evidence.make == nil)
        // Still a real reading: the clip was opened and its track examined.
        #expect(outcome.metadata.pixelWidth == 32)
    }

}
