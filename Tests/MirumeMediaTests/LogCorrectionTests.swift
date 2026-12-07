import Testing
import AVFoundation
import CoreImage
import Foundation
import MirumeCore
@testable import MirumeMedia

/// Renders a solid patch of one code value through a correction and reads the
/// result back.
///
/// Everything here runs in an **unmanaged** context — no working colour space —
/// because that is the domain the cube is defined on. It is also what the
/// correction's own contract asks for, so a test that quietly let Core Image
/// colour-manage the values would be testing a different transform than the one
/// that ships.
private func corrected(_ codeValue: Float, through correction: LogCorrection) -> SIMD3<Float> {
    var pixel = SIMD4<Float>(codeValue, codeValue, codeValue, 1)
    let input = withUnsafeBytes(of: &pixel) { bytes in
        CIImage(
            bitmapData: Data(bytes),
            bytesPerRow: MemoryLayout<SIMD4<Float>>.size,
            size: CGSize(width: 1, height: 1),
            format: .RGBAf,
            colorSpace: nil
        )
    }

    let context = CIContext(options: [.workingColorSpace: NSNull(), .outputColorSpace: NSNull()])
    var output = SIMD4<Float>()
    withUnsafeMutableBytes(of: &output) { bytes in
        guard let base = bytes.baseAddress else { return }
        context.render(
            correction.apply(to: input),
            toBitmap: base,
            rowBytes: MemoryLayout<SIMD4<Float>>.size,
            bounds: CGRect(x: 0, y: 0, width: 1, height: 1),
            format: .RGBAf,
            colorSpace: nil
        )
    }
    return SIMD3(output.x, output.y, output.z)
}

private func writeCube(named name: String, in directory: URL, body: String) throws -> URL {
    let url = directory.appending(path: "\(name).cube")
    try body.write(to: url, atomically: true, encoding: .utf8)
    return url
}

/// An identity table over the given domain — output equals input, so anything
/// the pipeline does *besides* the lookup shows up as a difference.
private func identityCube(dimension: Int = 4, domainMax: Double = 1) -> String {
    var text = "LUT_3D_SIZE \(dimension)\n"
    if domainMax != 1 { text = "DOMAIN_MIN 0 0 0\nDOMAIN_MAX \(domainMax) \(domainMax) \(domainMax)\n" + text }
    let step = 1.0 / Double(dimension - 1)
    for blue in 0..<dimension {
        for green in 0..<dimension {
            for red in 0..<dimension {
                text += "\(Double(red) * step) \(Double(green) * step) \(Double(blue) * step)\n"
            }
        }
    }
    return text
}

@Suite("Log correction as a Core Image stage")
struct LogCorrectionTests {
    /// Built once for the suite. A 64³ cube is a quarter of a million
    /// evaluations of the whole chain, and rebuilding it per test made the
    /// package's tests measurably slower for everyone sharing this worktree.
    // S-Log3 has an analytic conversion by construction, which the suite above
    // asserts; unwrapping it here keeps the shared instance a one-liner.
    static let sLog3 = LogCorrection(analytic: LogToRec709(profile: .sonySLog3)!)
    @Test("The GPU stage agrees with the maths it was built from")
    func cubeMatchesTheAnalyticConversion() throws {
        // The cube is a 64³ sampling of a smooth curve, so this is an
        // interpolation check as much as a plumbing one. The tolerances are the
        // measured worst case of that sampling — 0.011 of signal at the shoulder
        // knee, and 0.006 of channel drift off neutral there — rather than round
        // numbers: a regression that made the cube coarser would fail here.
        let conversion = try #require(LogToRec709(profile: .sonySLog3))
        let correction = Self.sLog3

        for code in [0.1, 0.25, 0.41055718475073, 0.6, 0.9] {
            let expected = conversion.rec709Signal(fromCodeValues: SIMD3(repeating: code))
            let actual = corrected(Float(code), through: correction)
            #expect(abs(Double(actual.x) - expected.x) < 0.012, "code \(code)")
            #expect(abs(actual.x - actual.y) < 0.007, "code \(code)")
        }
    }

    @Test("Correction adds the contrast log footage is missing")
    func flatFootageGainsContrast() throws {
        // The whole visible point of the feature: shadows go down, highlights go
        // up, mid grey stays where a colourist expects it.
        let correction = Self.sLog3

        let shadow = corrected(0.2, through: correction).x
        let grey = corrected(0.41055718475073, through: correction).x
        let highlight = corrected(0.8, through: correction).x

        #expect(shadow < 0.2)
        #expect(highlight > 0.8)
        #expect(abs(grey - 0.409) < 0.01)
    }

    @Test("An identity LUT is a no-op, so nothing else in the chain is moving values")
    func identityLUTChangesNothing() throws {
        let directory = URL(fileURLWithPath: NSTemporaryDirectory()).appending(path: "luts-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }

        let url = try writeCube(named: "identity", in: directory, body: identityCube(dimension: 8))
        let correction = LogCorrection(lut: try CubeLUT.load(contentsOf: url))

        for code in [0.0, 0.25, 0.5, 0.75, 1.0] {
            #expect(abs(corrected(Float(code), through: correction).x - Float(code)) < 0.01, "code \(code)")
        }
    }

    @Test("A LUT that declares a wider domain has its input rescaled, not clipped")
    func domainIsApplied() throws {
        let directory = URL(fileURLWithPath: NSTemporaryDirectory()).appending(path: "luts-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }

        // An identity table over 0…2: a code value of 1.0 sits halfway along it
        // and must come out at 0.5. Ignoring the domain would return 1.0 and
        // blow the highlights out.
        let url = try writeCube(named: "wide", in: directory, body: identityCube(dimension: 8, domainMax: 2))
        let lut = try CubeLUT.load(contentsOf: url)
        #expect(!lut.hasUnitDomain)

        let correction = LogCorrection(lut: lut)
        #expect(abs(corrected(1.0, through: correction).x - 0.5) < 0.01)
        #expect(abs(corrected(0.5, through: correction).x - 0.25) < 0.01)
    }

    @Test("A user's LUT wins over our analytic conversion")
    func lutOverridesAnalytic() throws {
        let directory = URL(fileURLWithPath: NSTemporaryDirectory()).appending(path: "luts-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        _ = try writeCube(named: "SLog3_to_709", in: directory, body: identityCube())

        let library = LUTLibrary(directory: directory)
        let correction = try #require(LogCorrection.correction(for: .sonySLog3, luts: library, dimension: 17))

        // The cache token proves which path was taken, and is the reason a user
        // dropping a LUT in regenerates the thumbnails it affects.
        #expect(correction.interpretation != .log(.sonySLog3))
        #expect(correction.interpretation.isCorrected)
        #expect(LogCorrection.correction(
            for: .sonySLog3,
            luts: LUTLibrary(directory: directory.appending(path: "empty")),
            dimension: 17
        )?.interpretation == .log(.sonySLog3))
    }

    @Test("A profile with neither published maths nor a LUT corrects nothing at all")
    func noGuessing() {
        let empty = LUTLibrary(directory: URL(fileURLWithPath: "/nonexistent-\(UUID().uuidString)"))
        // The state that puts "Interpret as Log…" in front of the user rather
        // than a wrong guess in front of their footage.
        #expect(LogCorrection.correction(for: .djiDLogM, luts: empty, dimension: 17) == nil)
        #expect(LogCorrection.correction(for: .appleLog2, luts: empty, dimension: 17) == nil)
        #expect(LogCorrection.correction(for: .panasonicVLog, luts: empty, dimension: 17) != nil)
    }
}

@Suite("Log correction through AVFoundation", .serialized)
struct LogCompositionTests {
    /// A two-patch clip: the left half at one code value, the right half at
    /// another. Synthetic, because this proves the *maths* travels through
    /// AVFoundation intact — proving the *detection* needs real camera files,
    /// which no generator can fake.
    private func writeClip(dark: UInt8, bright: UInt8) async throws -> URL {
        let url = URL(fileURLWithPath: NSTemporaryDirectory())
            .appending(path: "log-\(UUID().uuidString).mov")
        let size = 64

        let writer = try AVAssetWriter(outputURL: url, fileType: .mov)
        let input = AVAssetWriterInput(mediaType: .video, outputSettings: [
            AVVideoCodecKey: AVVideoCodecType.h264,
            AVVideoWidthKey: size,
            AVVideoHeightKey: size,
        ])
        input.expectsMediaDataInRealTime = false
        let adaptor = AVAssetWriterInputPixelBufferAdaptor(
            assetWriterInput: input,
            sourcePixelBufferAttributes: [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA]
        )
        writer.add(input)
        writer.startWriting()
        writer.startSession(atSourceTime: .zero)

        for frame in 0..<6 {
            guard let pool = adaptor.pixelBufferPool else { break }
            var buffer: CVPixelBuffer?
            CVPixelBufferPoolCreatePixelBuffer(nil, pool, &buffer)
            guard let buffer else { break }

            CVPixelBufferLockBaseAddress(buffer, [])
            if let base = CVPixelBufferGetBaseAddress(buffer) {
                let rowBytes = CVPixelBufferGetBytesPerRow(buffer)
                let bytes = base.assumingMemoryBound(to: UInt8.self)
                for y in 0..<size {
                    for x in 0..<size {
                        let value = x < size / 2 ? dark : bright
                        let offset = y * rowBytes + x * 4
                        bytes[offset] = value      // B
                        bytes[offset + 1] = value  // G
                        bytes[offset + 2] = value  // R
                        bytes[offset + 3] = 255
                    }
                }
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

    /// Mean value of one half of a frame, 0…1.
    private func brightness(of image: CGImage, left: Bool) -> Double {
        let width = image.width, height = image.height
        var pixels = [UInt8](repeating: 0, count: width * height * 4)
        guard let space = CGColorSpace(name: CGColorSpace.sRGB),
              let context = CGContext(
                  data: &pixels, width: width, height: height,
                  bitsPerComponent: 8, bytesPerRow: width * 4, space: space,
                  bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
              )
        else { return 0 }
        context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))

        // Sample away from the seam: H.264 chroma subsampling smears the edge.
        let columns = left ? (0..<(width / 4)) : ((width * 3 / 4)..<width)
        var total = 0.0
        var count = 0
        for y in (height / 4)..<(height * 3 / 4) {
            for x in columns {
                total += Double(pixels[(y * width + x) * 4]) / 255
                count += 1
            }
        }
        return count == 0 ? 0 : total / Double(count)
    }

    private func frame(of url: URL, composition: AVVideoComposition?) async throws -> CGImage {
        let asset = AVURLAsset(url: url)
        let generator = AVAssetImageGenerator(asset: asset)
        generator.requestedTimeToleranceBefore = .positiveInfinity
        generator.requestedTimeToleranceAfter = .positiveInfinity
        generator.videoComposition = composition
        let (image, _) = try await generator.image(at: CMTime(value: 2, timescale: 12))
        return image
    }

    @Test("The composition actually reaches the frames AVFoundation hands back")
    func compositionAppliesToDecodedFrames() async throws {
        // 0.2 and 0.8 in code value: S-Log3 puts the first well down in the toe
        // and the second several stops over white, so a working conversion
        // separates them further and a broken one leaves them alone.
        let url = try await writeClip(dark: 51, bright: 204)
        defer { try? FileManager.default.removeItem(at: url) }

        let conversion = try #require(LogToRec709(profile: .sonySLog3))
        let correction = LogCorrection(analytic: conversion, dimension: 17)
        let composition = try await correction.videoComposition(for: AVURLAsset(url: url))

        let plain = try await frame(of: url, composition: nil)
        let graded = try await frame(of: url, composition: composition)

        let plainShadow = brightness(of: plain, left: true)
        let plainHighlight = brightness(of: plain, left: false)
        let gradedShadow = brightness(of: graded, left: true)
        let gradedHighlight = brightness(of: graded, left: false)

        #expect(gradedShadow < plainShadow - 0.02)
        #expect(gradedHighlight > plainHighlight + 0.02)
        #expect(gradedHighlight - gradedShadow > plainHighlight - plainShadow)
    }

    @Test("The thumbnailer takes the same composition, so grid and player agree")
    func thumbnailsUseTheSameComposition() async throws {
        let url = try await writeClip(dark: 51, bright: 204)
        defer { try? FileManager.default.removeItem(at: url) }

        let correction = try #require(LogCorrection.correction(
            for: .sonySLog3,
            luts: LUTLibrary(directory: URL(fileURLWithPath: "/nonexistent-\(UUID().uuidString)")),
            dimension: 17
        ))
        let composition = try await correction.videoComposition(for: AVURLAsset(url: url))

        let plain = try await VideoThumbnailer().thumbnail(for: url, tier: .grid)
        let graded = try await VideoThumbnailer().thumbnail(for: url, tier: .grid, videoComposition: composition)

        #expect(!graded.data.isEmpty)
        #expect(graded.pixelWidth == plain.pixelWidth)
        // Same frame, different pixels: the corrected tile is what the cache
        // stores under the profile's colour-interpretation key.
        #expect(graded.data != plain.data)
    }
}
