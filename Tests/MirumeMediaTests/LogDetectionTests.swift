import Testing
import AVFoundation
import CoreGraphics
import CoreMedia
import Foundation
import MirumeCore
@testable import MirumeMedia

@Suite("Log detection rules")
struct LogDetectorTests {
    private let detector = LogDetector()

    private func wideGamut(bits: Int?, make: String?, model: String? = nil) -> ClipColorEvidence {
        ClipColorEvidence(
            transferFunction: kCMFormatDescriptionTransferFunction_ITU_R_709_2 as String,
            colorPrimaries: kCMFormatDescriptionColorPrimaries_ITU_R_2020 as String,
            bitsPerComponent: bits,
            make: make,
            model: model
        )
    }

    @Test("An Apple Log tag is a certainty, and needs no corroboration")
    func appleLogTag() {
        let evidence = ClipColorEvidence(
            logTransferFunction: kCVImageBufferLogTransferFunction_AppleLog as String
        )
        #expect(detector.evaluate(evidence) == .log(LogDetection(
            profile: .appleLog, confidence: .high, origin: .formatDescriptionTag
        )))
    }

    @Test("Apple Log 2 is tagged too, and is not read as Apple Log")
    func appleLog2Tag() {
        let evidence = ClipColorEvidence(
            logTransferFunction: kCVImageBufferLogTransferFunction_AppleLog2 as String
        )
        // Same curve, different gamut — which is exactly why it must not fall
        // through to Apple Log's analytic conversion.
        #expect(detector.evaluate(evidence).detection?.profile == .appleLog2)
    }

    @Test("Sony's XML states the gamut, not merely the curve")
    func sonySidecarNamesTheVariant() {
        #expect(detector.evaluate(ClipColorEvidence(), sidecar: .sLog3Cine) == .log(LogDetection(
            profile: .sonySLog3Cine, confidence: .high, origin: .vendorSidecar
        )))
        #expect(detector.evaluate(ClipColorEvidence(), sidecar: .sLog3).detection?.profile == .sonySLog3)
        #expect(detector.evaluate(ClipColorEvidence(), sidecar: .sLog2).detection?.profile == .sonySLog2)
    }

    @Test("A camera saying Rec.709 outranks every heuristic that says otherwise")
    func sidecarVetoesTheHeuristic() {
        // The false-positive guard, and the reason `notLog` exists. This clip
        // has a colr mismatch and 10 bits — everything the heuristic wants — and
        // Sony's own XML says it was shot Rec.709.
        let evidence = wideGamut(bits: 10, make: "Sony")
        #expect(detector.evaluate(evidence) == .log(LogDetection(
            profile: .sonySLog3, confidence: .medium, origin: .heuristic
        )))
        #expect(detector.evaluate(evidence, sidecar: .rec709) == .notLog(origin: .vendorSidecar))
        #expect(detector.evaluate(evidence, sidecar: .hlg) == .notLog(origin: .vendorSidecar))
    }

    @Test("A vendor atom naming D-Log M is not read as D-Log")
    func vendorAtomLongestMatch() {
        let dlogM = ClipColorEvidence(metadataStrings: ["dji mavic 3", "gamma: d-log m"])
        let dlog = ClipColorEvidence(metadataStrings: ["dji", "d-log"])
        #expect(detector.evaluate(dlogM).detection?.profile == .djiDLogM)
        #expect(detector.evaluate(dlog).detection?.profile == .djiDLog)
        #expect(detector.evaluate(dlogM).detection?.origin == .vendorAtom)
    }

    @Test("Bit depth is what separates 'correct with a badge' from 'offer it'")
    func confidenceFollowsCorroboration() {
        // 10-bit plus a colr mismatch is corroborated enough to apply with a
        // badge; the same tagging at 8 bits is a guess worth offering.
        #expect(detector.evaluate(wideGamut(bits: 10, make: "Panasonic")).detection?.confidence == .medium)
        #expect(detector.evaluate(wideGamut(bits: 8, make: "Panasonic")).detection?.confidence == .low)
        #expect(detector.evaluate(wideGamut(bits: nil, make: "Panasonic")).detection?.confidence == .low)
    }

    @Test("Each body's own log is the one guessed for it")
    func vendorProfiles() {
        let expected: [(String, LogProfile)] = [
            ("Sony", .sonySLog3),
            ("Panasonic", .panasonicVLog),
            ("LUMIX", .panasonicVLog),
            ("Canon", .canonCLog3),
            ("NIKON CORPORATION", .nikonNLog),
            ("FUJIFILM", .fujiFLog2),
            ("DJI", .djiDLog),
        ]
        for (make, profile) in expected {
            #expect(detector.evaluate(wideGamut(bits: 10, make: make)).detection?.profile == profile, "\(make)")
        }
    }

    @Test("Ordinary Rec.709 footage is left alone")
    func noMismatchNoDetection() {
        // 709 transfer on 709 primaries: nothing suspicious, whatever the body.
        let plain = ClipColorEvidence(
            transferFunction: kCMFormatDescriptionTransferFunction_ITU_R_709_2 as String,
            colorPrimaries: kCMFormatDescriptionColorPrimaries_ITU_R_709_2 as String,
            bitsPerComponent: 10,
            make: "Sony"
        )
        #expect(detector.evaluate(plain) == .unknown)
        #expect(detector.evaluate(ClipColorEvidence()) == .unknown)
    }

    @Test("A 709 transfer function is never read as evidence against log")
    func sevenOhNineIsNotANegative() {
        // The counterexample that decides where the rules live: Sony, Panasonic
        // and Canon all tag log footage with a 709 transfer function, so reading
        // that as "not log" would mark real log footage as ordinary and store a
        // verdict that stops anything looking again — invisible, because
        // uncorrected log just looks like flat footage.
        let sonyLog = ClipColorEvidence(
            transferFunction: kCMFormatDescriptionTransferFunction_ITU_R_709_2 as String,
            colorPrimaries: kCMFormatDescriptionColorPrimaries_ITU_R_2020 as String,
            bitsPerComponent: 10,
            make: "Sony"
        )
        #expect(detector.evaluate(sonyLog).detection?.profile == .sonySLog3)

        // Even with nothing else to go on, plain 709 tagging is silence, not a
        // negative: it is the state where a later tier still deserves a look.
        let plain = ClipColorEvidence(
            transferFunction: kCMFormatDescriptionTransferFunction_ITU_R_709_2 as String,
            colorPrimaries: kCMFormatDescriptionColorPrimaries_ITU_R_709_2 as String,
            bitsPerComponent: 8,
            make: "Sony"
        )
        #expect(detector.evaluate(plain) == .unknown)
    }

    @Test("Coherent Rec.2020 tagging is not a mismatch")
    func rec2020TaggingIsNotSuspicious() {
        // A 2020 transfer function paired with 2020 primaries is legitimate
        // wide-gamut tagging, not a lazy camera. Its curve is near enough 709's
        // that Apple documents them as equivalent, which makes it tempting to
        // treat as the same signal — and would put a correction on footage that
        // was tagged correctly.
        let coherent = ClipColorEvidence(
            transferFunction: kCMFormatDescriptionTransferFunction_ITU_R_2020 as String,
            colorPrimaries: kCMFormatDescriptionColorPrimaries_ITU_R_2020 as String,
            bitsPerComponent: 10,
            make: "Sony"
        )
        #expect(!coherent.hasColrMismatch)
        #expect(detector.evaluate(coherent) == .unknown)
    }

    @Test("HDR display transfer functions are a definitive negative")
    func hdrIsNotLog() {
        // PQ and HLG are how finished HDR is delivered; the system tone-maps
        // them itself. Storable, so this footage is examined once ever.
        for transfer in [
            kCMFormatDescriptionTransferFunction_SMPTE_ST_2084_PQ as String,
            kCMFormatDescriptionTransferFunction_ITU_R_2100_HLG as String,
        ] {
            let evidence = ClipColorEvidence(
                transferFunction: transfer,
                colorPrimaries: kCMFormatDescriptionColorPrimaries_ITU_R_2020 as String,
                bitsPerComponent: 10,
                make: "Sony"
            )
            #expect(detector.evaluate(evidence) == .notLog(origin: .formatDescriptionTag))
        }
    }

    @Test("An Apple clip with no log tag is definitively not log")
    func appleWithoutTagIsNotLog() {
        // Apple writes the tag whenever the footage is Apple Log, which no other
        // vendor does — so this reasoning is available for exactly one make.
        let iPhone = ClipColorEvidence(
            transferFunction: kCMFormatDescriptionTransferFunction_ITU_R_709_2 as String,
            colorPrimaries: kCMFormatDescriptionColorPrimaries_P3_D65 as String,
            bitsPerComponent: 10,
            make: "Apple",
            model: "iPhone 17 Pro"
        )
        #expect(detector.evaluate(iPhone) == .notLog(origin: .formatDescriptionTag))

        // The same tagging from a body that does not make that promise stays a
        // positive, because P3 primaries on a 709 transfer is a mismatch.
        let other = ClipColorEvidence(
            transferFunction: kCMFormatDescriptionTransferFunction_ITU_R_709_2 as String,
            colorPrimaries: kCMFormatDescriptionColorPrimaries_P3_D65 as String,
            bitsPerComponent: 10,
            make: "Panasonic"
        )
        #expect(detector.evaluate(other).detection?.profile == .panasonicVLog)
    }

    @Test("A positive tag outranks both negatives")
    func positivesWinOverNegatives() {
        // An Apple Log clip carries an HDR-ish tagging and an Apple make; the
        // log tag is the more specific claim and has to be checked first.
        let appleLog = ClipColorEvidence(
            logTransferFunction: kCVImageBufferLogTransferFunction_AppleLog as String,
            transferFunction: kCMFormatDescriptionTransferFunction_ITU_R_2100_HLG as String,
            make: "Apple"
        )
        #expect(detector.evaluate(appleLog).detection?.profile == .appleLog)

        // And a Sony XML naming a log gamma beats an HDR transfer tag too.
        let taggedHDR = ClipColorEvidence(
            transferFunction: kCMFormatDescriptionTransferFunction_ITU_R_2100_HLG as String,
            make: "Sony"
        )
        #expect(detector.evaluate(taggedHDR, sidecar: .sLog3).detection?.profile == .sonySLog3)
    }

    @Test("A body we have no profile for produces no guess")
    func unknownVendor() {
        // Better an uncorrected clip and an "Interpret as Log…" affordance than
        // a confident conversion through the wrong curve.
        #expect(detector.evaluate(wideGamut(bits: 10, make: "Blackmagic Design")) == .unknown)
        #expect(detector.evaluate(wideGamut(bits: 10, make: nil)) == .unknown)
    }
}

@Suite("Histogram tier")
struct LogRefinementTests {
    private let detector = LogDetector()
    private let flat = LumaFlatness(shadowFraction: 0.0, highlightFraction: 0.0, meanLuma: 0.45)
    private let contrasty = LumaFlatness(shadowFraction: 0.08, highlightFraction: 0.06, meanLuma: 0.5)

    @Test("A flat picture promotes a guess; a contrasty one demotes it")
    func movesConfidence() {
        let low = LogDetectionOutcome.log(LogDetection(profile: .sonySLog3, confidence: .low, origin: .heuristic))
        let medium = LogDetectionOutcome.log(LogDetection(profile: .sonySLog3, confidence: .medium, origin: .heuristic))

        #expect(detector.refine(low, with: flat).detection?.confidence == .medium)
        #expect(detector.refine(medium, with: contrasty).detection?.confidence == .low)
        #expect(detector.refine(medium, with: flat).detection?.confidence == .medium)
    }

    @Test("It never starts a detection of its own")
    func neverInitiates() {
        // Fog, a white wall and an underexposed interior all read flat. Flatness
        // corroborates a suspicion; it is not evidence on its own.
        #expect(detector.refine(.unknown, with: flat) == .unknown)
        #expect(detector.refine(.notLog(origin: .vendorSidecar), with: flat) == .notLog(origin: .vendorSidecar))
    }

    @Test("It cannot overrule a camera that stated its gamma")
    func leavesDefinitiveAnswersAlone() {
        let definitive = LogDetectionOutcome.log(LogDetection(
            profile: .appleLog, confidence: .high, origin: .formatDescriptionTag
        ))
        #expect(detector.refine(definitive, with: contrasty) == definitive)
    }
}

@Suite("Luma flatness")
struct LumaFlatnessTests {
    private func image(_ draw: (CGContext, Int) -> Void, size: Int = 64) -> CGImage? {
        guard let space = CGColorSpace(name: CGColorSpace.sRGB),
              let context = CGContext(
                  data: nil, width: size, height: size,
                  bitsPerComponent: 8, bytesPerRow: 0, space: space,
                  bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
              )
        else { return nil }
        draw(context, size)
        return context.makeImage()
    }

    @Test("Footage that never reaches black or white reads as log")
    func flatFrame() throws {
        // A gradient confined to 20%…60%, which is roughly where a log clip's
        // whole picture lives.
        let frame = try #require(image { context, size in
            for y in 0..<size {
                let value = 0.2 + 0.4 * Double(y) / Double(size)
                context.setFillColor(CGColor(red: value, green: value, blue: value, alpha: 1))
                context.fill(CGRect(x: 0, y: y, width: size, height: 1))
            }
        })
        let flatness = try #require(LumaFlatness.measure(frame))
        #expect(flatness.shadowFraction == 0)
        #expect(flatness.highlightFraction == 0)
        #expect(flatness.looksLog)
    }

    @Test("Footage with real blacks and whites does not")
    func contrastyFrame() throws {
        let frame = try #require(image { context, size in
            context.setFillColor(CGColor(red: 0, green: 0, blue: 0, alpha: 1))
            context.fill(CGRect(x: 0, y: 0, width: size, height: size))
            context.setFillColor(CGColor(red: 1, green: 1, blue: 1, alpha: 1))
            context.fill(CGRect(x: 0, y: 0, width: size, height: size / 2))
        })
        let flatness = try #require(LumaFlatness.measure(frame))
        #expect(flatness.shadowFraction > 0.4)
        #expect(flatness.highlightFraction > 0.4)
        #expect(!flatness.looksLog)
    }

    @Test("A black frame is not mistaken for perfectly flat log")
    func blackFrame() throws {
        // No highlights, and by the shadow threshold alone it would look like
        // textbook log. The mean is what catches it — and cameras do start on
        // black, which is why the poster frame is never taken at t=0 either.
        let frame = try #require(image { context, size in
            context.setFillColor(CGColor(red: 0, green: 0, blue: 0, alpha: 1))
            context.fill(CGRect(x: 0, y: 0, width: size, height: size))
        })
        let flatness = try #require(LumaFlatness.measure(frame))
        #expect(!flatness.looksLog)
    }
}

@Suite("Sony clip XML")
struct SonyClipMetadataTests {
    @Test("Both shapes of the attribute are read")
    func bothForms() {
        let attribute = #"<VideoFrame videoCodec="AVC_3840_2160" captureGammaEquation="s-log3-cine"/>"#
        let item = #"<Item name="CaptureGammaEquation" value="s-log3"/>"#
        #expect(SonyClipMetadata.gamma(inXML: attribute) == .sLog3Cine)
        #expect(SonyClipMetadata.gamma(inXML: item) == .sLog3)
    }

    @Test("The .Cine variant is never flattened to plain S-Log3")
    func cineIsDistinct() {
        // Same curve, different gamut: reading one as the other is a real, if
        // subtle, saturation error.
        #expect(SonyClipMetadata.gamma(named: "s-log3-cine") == .sLog3Cine)
        #expect(SonyClipMetadata.gamma(named: "s-log3") == .sLog3)
    }

    @Test("Rec.709 and HLG are answers, not silence")
    func nonLogGammas() {
        #expect(SonyClipMetadata.gamma(inXML: #"captureGammaEquation="rec709""#) == .rec709)
        #expect(SonyClipMetadata.gamma(inXML: #"captureGammaEquation="hlg3""#) == .hlg)
    }

    @Test("An XML without the keyword, or with a gamma we do not know, says nothing")
    func silence() {
        #expect(SonyClipMetadata.gamma(inXML: "<NonRealTimeMeta/>") == nil)
        #expect(SonyClipMetadata.gamma(inXML: #"captureGammaEquation="s-cinetone""#) == nil)
    }

    @Test("The sidecar is found beside the clip, by the name Sony gives it")
    func findsSidecar() throws {
        let directory = URL(fileURLWithPath: NSTemporaryDirectory()).appending(path: "clip-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }

        let clip = directory.appending(path: "C0001.MP4")
        try Data().write(to: clip)
        try #"<VideoFrame captureGammaEquation="s-log3"/>"#
            .write(to: directory.appending(path: "C0001M01.XML"), atomically: true, encoding: .utf8)

        #expect(SonyClipMetadata.gamma(besideClip: clip) == .sLog3)
        #expect(SonyClipMetadata.gamma(besideClip: directory.appending(path: "C0002.MP4")) == nil)
    }
}

@Suite("Detection against a real file", .serialized)
struct LogDetectionFileTests {
    /// A clip tagged the way a log camera tags one: wide primaries, a 709
    /// transfer function, and a make in the metadata.
    private func writeClip(make: String) async throws -> URL {
        let url = URL(fileURLWithPath: NSTemporaryDirectory())
            .appending(path: "detect-\(UUID().uuidString).mov")
        let writer = try AVAssetWriter(outputURL: url, fileType: .mov)

        let input = AVAssetWriterInput(mediaType: .video, outputSettings: [
            AVVideoCodecKey: AVVideoCodecType.h264,
            AVVideoWidthKey: 64,
            AVVideoHeightKey: 64,
            AVVideoColorPropertiesKey: [
                AVVideoColorPrimariesKey: AVVideoColorPrimaries_ITU_R_2020,
                AVVideoTransferFunctionKey: AVVideoTransferFunction_ITU_R_709_2,
                AVVideoYCbCrMatrixKey: AVVideoYCbCrMatrix_ITU_R_2020,
            ],
        ])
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
        guard writer.status == .completed else { throw ThumbnailError.noVideoTrack(url) }
        return url
    }

    @Test("The colour tagging and the make are read off an actual file")
    func readsEvidenceFromDisk() async throws {
        // Synthetic files can prove the *reading*. They cannot prove the
        // detection — the Sony XML, the DJI atom and real-world colr tagging
        // need a few seconds of footage per body, which is where the risk is.
        let url = try await writeClip(make: "Panasonic")
        defer { try? FileManager.default.removeItem(at: url) }

        let evidence = try #require(await LogDetector().evidence(for: AVURLAsset(url: url)))
        #expect(evidence.hasColrMismatch)
        #expect(evidence.vendor.contains("panasonic"))

        // 8-bit H.264, so this lands on "offer it", not "apply it".
        let outcome = await LogDetector().detect(clip: url)
        #expect(outcome.detection?.profile == .panasonicVLog)
        #expect(outcome.detection?.confidence == .low)
        #expect(!outcome.appliesAutomatically)
    }

    @Test("A clip tagged plain Rec.709 is left alone")
    func plainFootageIsUntouched() async throws {
        let url = URL(fileURLWithPath: NSTemporaryDirectory())
            .appending(path: "plain-\(UUID().uuidString).mov")
        defer { try? FileManager.default.removeItem(at: url) }

        let writer = try AVAssetWriter(outputURL: url, fileType: .mov)
        let input = AVAssetWriterInput(mediaType: .video, outputSettings: [
            AVVideoCodecKey: AVVideoCodecType.h264,
            AVVideoWidthKey: 64,
            AVVideoHeightKey: 64,
        ])
        let adaptor = AVAssetWriterInputPixelBufferAdaptor(
            assetWriterInput: input,
            sourcePixelBufferAttributes: [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA]
        )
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
                memset(base, 128, CVPixelBufferGetBytesPerRow(buffer) * CVPixelBufferGetHeight(buffer))
            }
            CVPixelBufferUnlockBaseAddress(buffer, [])
            while !input.isReadyForMoreMediaData { try await Task.sleep(for: .milliseconds(5)) }
            adaptor.append(buffer, withPresentationTime: CMTime(value: CMTimeValue(frame), timescale: 12))
        }
        input.markAsFinished()
        await writer.finishWriting()

        #expect(await LogDetector().detect(clip: url) == .unknown)
    }
}
