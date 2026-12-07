import AVFoundation
import CoreImage
import Foundation
import MirumeCore
import MirumeMedia
import Testing
@testable import MirumeDevelop

/// A synthetic clip (left half red, right half blue), read back through its
/// composition the way the player does.
@Suite("Video develop")
struct VideoDevelopTests {
    static let width = 640, height = 360

    /// A LUT is one `CIColorCube` pass: it fits a clip's frame budget, so the
    /// video tool set takes it (unlike the per-still detail work).
    @Test("A clip takes the LUT tool")
    func videoToolsIncludeLUT() {
        #expect(EditRecipe.videoTools.contains(.lut))
        #expect(EditRecipe.Tool.lut.isAvailableForVideo)
    }

    /// Writes a few frames of left-red / right-blue.
    static func makeClip(frames: Int = 6, width: Int = VideoDevelopTests.width,
                         height: Int = VideoDevelopTests.height,
                         metadata: [AVMetadataItem] = []) async throws -> URL {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("video-develop-\(UUID().uuidString).mov")
        let writer = try AVAssetWriter(outputURL: url, fileType: .mov)
        writer.metadata = metadata
        let input = AVAssetWriterInput(mediaType: .video, outputSettings: [
            AVVideoCodecKey: AVVideoCodecType.h264, AVVideoWidthKey: width, AVVideoHeightKey: height,
            AVVideoCompressionPropertiesKey: [AVVideoQualityKey: 0.95] as [String: Any],
        ])
        let adaptor = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: input, sourcePixelBufferAttributes: [
            kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA,
            kCVPixelBufferWidthKey as String: width, kCVPixelBufferHeightKey as String: height,
        ])
        writer.add(input)
        writer.startWriting()
        writer.startSession(atSourceTime: .zero)
        var buffer: CVPixelBuffer?
        CVPixelBufferCreate(nil, width, height, kCVPixelFormatType_32BGRA, nil, &buffer)
        let pixels = try #require(buffer)
        do {
            CVPixelBufferLockBaseAddress(pixels, [])
            let base = CVPixelBufferGetBaseAddress(pixels)!.assumingMemoryBound(to: UInt8.self)
            let stride = CVPixelBufferGetBytesPerRow(pixels)
            for y in 0..<height {
                for x in 0..<width {
                    let p = base + y * stride + x * 4
                    let red = x < width / 2
                    p[0] = red ? 40 : 200   // B
                    p[1] = 60               // G
                    p[2] = red ? 200 : 40   // R
                    p[3] = 255
                }
            }
            CVPixelBufferUnlockBaseAddress(pixels, [])
        }
        for frame in 0..<frames {
            while !input.isReadyForMoreMediaData { try await Task.sleep(for: .milliseconds(5)) }
            adaptor.append(pixels, withPresentationTime: CMTime(value: Int64(frame), timescale: 30))
        }
        input.markAsFinished()
        await writer.finishWriting()
        return url
    }

    struct Frame {
        var width: Int, height: Int
        /// (r, g, b) 0…255 at a point given as fractions, origin top-left.
        var pixel: (Double, Double) -> (Int, Int, Int)
    }

    /// The first frame the composition produces.
    static func firstFrame(of url: URL, composition: AVVideoComposition) async throws -> Frame {
        let asset = AVURLAsset(url: url)
        let track = try #require(try await asset.loadTracks(withMediaType: .video).first)
        let reader = try AVAssetReader(asset: asset)
        let output = AVAssetReaderVideoCompositionOutput(videoTracks: [track], videoSettings: [
            kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA,
        ])
        output.videoComposition = composition
        reader.add(output)
        #expect(reader.startReading())
        let sample = try #require(output.copyNextSampleBuffer())
        let buffer = try #require(CMSampleBufferGetImageBuffer(sample))
        CVPixelBufferLockBaseAddress(buffer, .readOnly)
        defer { CVPixelBufferUnlockBaseAddress(buffer, .readOnly) }
        let w = CVPixelBufferGetWidth(buffer), h = CVPixelBufferGetHeight(buffer)
        let stride = CVPixelBufferGetBytesPerRow(buffer)
        let base = CVPixelBufferGetBaseAddress(buffer)!.assumingMemoryBound(to: UInt8.self)
        // Copy the few pixels needed so the buffer can unlock.
        let copy = Array(UnsafeBufferPointer(start: base, count: stride * h))
        reader.cancelReading()
        return Frame(width: w, height: h) { fx, fy in
            let x = min(max(Int(fx * Double(w)), 0), w - 1), y = min(max(Int(fy * Double(h)), 0), h - 1)
            let i = y * stride + x * 4
            return (Int(copy[i + 2]), Int(copy[i + 1]), Int(copy[i]))
        }
    }

    func frame(_ recipe: EditRecipe) async throws -> Frame {
        let url = try await Self.makeClip()
        defer { try? FileManager.default.removeItem(at: url) }
        let box = VideoRecipeBox(recipe)
        let composition = try await VideoDevelop.composition(for: AVURLAsset(url: url), log: nil, box: box)
        return try await Self.firstFrame(of: url, composition: composition)
    }

    @Test("the subset keeps look and framing, drops per-still work")
    func subset() {
        var recipe = EditRecipe()
        recipe.exposure = .init()
        recipe.exposure?.exposure = 1
        var sharpening = EditRecipe.Sharpening()
        sharpening.amount = 80
        recipe.sharpening = sharpening
        var clarity = EditRecipe.Clarity()
        clarity.clarity = 30
        clarity.structure = 40
        recipe.clarity = clarity
        var geometry = EditRecipe.Geometry()
        geometry.angle = 3
        recipe.geometry = geometry
        recipe.keystone = .init()
        recipe.keystone?.vertical = 20

        let subset = recipe.videoSubset
        #expect(subset.exposure?.exposure == 1)
        #expect(subset.geometry?.angle == 3)
        #expect(subset.clarity?.clarity == 30)
        #expect(subset.clarity?.structure == 0)
        #expect(subset.sharpening == nil)
        #expect(subset.keystone == nil)
        #expect(EditRecipe.Tool.sharpening.isAvailableForVideo == false)
        #expect(EditRecipe.Tool.exposure.isAvailableForVideo)
    }

    @Test("an empty recipe leaves the frame as it was")
    func identity() async throws {
        let f = try await frame(EditRecipe())
        #expect(f.width == Self.width && f.height == Self.height)
        let (r, _, b) = f.pixel(0.25, 0.5)
        #expect(r > 150 && b < 90)
    }

    @Test("exposure brightens the frame")
    func exposure() async throws {
        let plain = try await frame(EditRecipe())
        var recipe = EditRecipe()
        recipe.exposure = .init()
        recipe.exposure?.exposure = 1.5
        let bright = try await frame(recipe)
        #expect(bright.width == Self.width)
        #expect(bright.pixel(0.25, 0.5).0 > plain.pixel(0.25, 0.5).0)
    }

    @Test("a crop sets the render size and keeps the picture's proportions")
    func crop() async throws {
        var recipe = EditRecipe()
        var geometry = EditRecipe.Geometry()
        geometry.crop = NormalizedRect(x: 0, y: 0, width: 0.5, height: 1)
        recipe.geometry = geometry
        let f = try await frame(recipe)
        #expect(f.width == 320 && f.height == 360)
        // The left half is the red half: no blue anywhere in it.
        for fx in [0.1, 0.5, 0.9] {
            let (r, _, b) = f.pixel(fx, 0.5)
            #expect(r > 150 && b < 90, "x \(fx)")
        }
    }

    @Test("a quarter turn swaps the render size")
    func rotate() async throws {
        var recipe = EditRecipe()
        var geometry = EditRecipe.Geometry()
        geometry.quarterTurns = 1
        recipe.geometry = geometry
        let f = try await frame(recipe)
        #expect(f.width == 360 && f.height == 640)
    }

    @Test("the box changes what the next frame shows, without a rebuild")
    func boxIsLive() async throws {
        let url = try await Self.makeClip()
        defer { try? FileManager.default.removeItem(at: url) }
        let box = VideoRecipeBox()
        let composition = try await VideoDevelop.composition(for: AVURLAsset(url: url), log: nil, box: box)
        let before = try await Self.firstFrame(of: url, composition: composition)
        var recipe = EditRecipe()
        recipe.exposure = .init()
        recipe.exposure?.exposure = 1.5
        box.set(recipe)
        let after = try await Self.firstFrame(of: url, composition: composition)
        #expect(after.pixel(0.25, 0.5).0 > before.pixel(0.25, 0.5).0)
    }

    // MARK: Measurement (opt-in: MIRUME_VIDEO_BENCH=1)

    /// Milliseconds per frame reading `frames` frames through a composition.
    static func readTime(url: URL, composition: AVVideoComposition, frames: Int) async throws -> Double {
        let asset = AVURLAsset(url: url)
        let track = try #require(try await asset.loadTracks(withMediaType: .video).first)
        let reader = try AVAssetReader(asset: asset)
        let output = AVAssetReaderVideoCompositionOutput(videoTracks: [track], videoSettings: [
            kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA,
        ])
        output.videoComposition = composition
        reader.add(output)
        #expect(reader.startReading())
        // The first frame pays for kernel compilation and pipeline setup.
        _ = output.copyNextSampleBuffer()
        let start = ContinuousClock.now
        var count = 0
        while count < frames, output.copyNextSampleBuffer() != nil { count += 1 }
        let elapsed = ContinuousClock.now - start
        reader.cancelReading()
        let ms = Double(elapsed.components.seconds) * 1000 + Double(elapsed.components.attoseconds) / 1e15
        return ms / Double(max(count, 1))
    }

    @Test("4K frame cost", .enabled(if: ProcessInfo.processInfo.environment["MIRUME_VIDEO_BENCH"] != nil))
    func fourK() async throws {
        let env = ProcessInfo.processInfo.environment
        let url: URL
        var created = false
        if let path = env["MIRUME_VIDEO_FIXTURE"] {
            url = URL(fileURLWithPath: path)
        } else {
            url = try await Self.makeClip(frames: 90, width: 3840, height: 2160)
            created = true
        }
        defer { if created { try? FileManager.default.removeItem(at: url) } }

        var look = EditRecipe()
        look.whiteBalance = .init(temperature: 5200, tint: 8)
        look.exposure = .init()
        look.exposure?.exposure = 0.4
        look.exposure?.contrast = 12
        var curves = EditRecipe.Curves()
        curves.rgb = [.init(0, 0), .init(0.25, 0.2), .init(0.75, 0.82), .init(1, 1)]
        look.curves = curves
        var balance = EditRecipe.ColorBalance()
        balance.shadows = .init(hue: 220, amount: 20)
        balance.highlights = .init(hue: 40, amount: 15)
        look.colorBalance = balance

        var rows: [String] = []
        for (name, recipe) in [("passthrough", EditRecipe()), ("wb+exposure+curves+balance", look)] {
            let composition = try await VideoDevelop.composition(
                for: AVURLAsset(url: url), log: nil, box: VideoRecipeBox(recipe))
            let ms = try await Self.readTime(url: url, composition: composition, frames: 60)
            rows.append(String(format: "%@: %.1f ms/frame at %.0fx%.0f", name, ms,
                               composition.renderSize.width, composition.renderSize.height))
        }
        print("VIDEOBENCH", rows.joined(separator: " | "))
    }

    // MARK: Paused frame refresh (what the viewer's refreshFrame relies on)

    /// The pixel at (fx, fy) of what the player item shows now, via a video output.
    @MainActor
    static func shown(_ output: AVPlayerItemVideoOutput, at time: CMTime, fx: Double, fy: Double) async -> (Int, Int, Int)? {
        for _ in 0..<60 {
            if let buffer = output.copyPixelBuffer(forItemTime: time, itemTimeForDisplay: nil) {
                CVPixelBufferLockBaseAddress(buffer, .readOnly)
                defer { CVPixelBufferUnlockBaseAddress(buffer, .readOnly) }
                let w = CVPixelBufferGetWidth(buffer), h = CVPixelBufferGetHeight(buffer)
                let stride = CVPixelBufferGetBytesPerRow(buffer)
                let base = CVPixelBufferGetBaseAddress(buffer)!.assumingMemoryBound(to: UInt8.self)
                let i = min(Int(fy * Double(h)), h - 1) * stride + min(Int(fx * Double(w)), w - 1) * 4
                return (Int(base[i + 2]), Int(base[i + 1]), Int(base[i]))
            }
            try? await Task.sleep(for: .milliseconds(20))
        }
        return nil
    }

    /// Measured on this SDK: a zero-tolerance seek to the *same* time does
    /// not re-run the composition (the frame is cached), a seek away and
    /// back does, and so does assigning the item's composition again, which
    /// needs no seek. The viewer uses the assignment.
    @MainActor
    @Test("a paused frame re-renders when the item's composition is assigned again")
    func pausedRefresh() async throws {
        let url = try await Self.makeClip(frames: 30)
        defer { try? FileManager.default.removeItem(at: url) }
        let box = VideoRecipeBox()
        let asset = AVURLAsset(url: url)
        let composition = try await VideoDevelop.composition(for: asset, log: nil, box: box)
        let item = AVPlayerItem(asset: asset)
        item.videoComposition = composition
        let output = AVPlayerItemVideoOutput(pixelBufferAttributes: [
            kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA,
        ])
        item.add(output)
        let player = AVPlayer(playerItem: item)
        player.pause()
        await player.seek(to: .zero, toleranceBefore: .zero, toleranceAfter: .zero)
        let before = try #require(await Self.shown(output, at: .zero, fx: 0.25, fy: 0.5))

        var recipe = EditRecipe()
        recipe.exposure = .init()
        recipe.exposure?.exposure = 1.5
        box.set(recipe)
        item.videoComposition = composition
        try await Task.sleep(for: .milliseconds(300))
        let after = try #require(await Self.shown(output, at: .zero, fx: 0.25, fy: 0.5))
        #expect(after.0 > before.0)
    }

    // MARK: Edited poster (the grid tile of an edited clip)

    /// The tile's pixel at fractions of its size, 0…255.
    static func tilePixel(_ tile: ThumbnailImage, _ fx: Double, _ fy: Double) throws -> (Int, Int, Int) {
        let source = try #require(CGImageSourceCreateWithData(tile.data as CFData, nil))
        let image = try #require(CGImageSourceCreateImageAtIndex(source, 0, nil))
        let w = image.width, h = image.height
        let context = try #require(CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w * 4,
                                             space: CGColorSpace(name: CGColorSpace.sRGB)!,
                                             bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue))
        context.draw(image, in: CGRect(x: 0, y: 0, width: w, height: h))
        let bytes = try #require(context.data).assumingMemoryBound(to: UInt8.self)
        let x = min(Int(fx * Double(w)), w - 1), y = min(Int(fy * Double(h)), h - 1)
        // CGContext rows run bottom-up; fy is from the top.
        let row = h - 1 - y
        let p = bytes + row * w * 4 + x * 4
        return (Int(p[0]), Int(p[1]), Int(p[2]))
    }

    @Test("an edited clip's poster shows the look; a crop reshapes it")
    func editedPoster() async throws {
        let url = try await Self.makeClip(frames: 12)
        defer { try? FileManager.default.removeItem(at: url) }
        let asset = AVURLAsset(url: url)

        let plain = try await VideoDevelop.editedPoster(
            for: asset, url: url, recipe: EditRecipe(), log: nil, tier: .grid)
        // A 640 px clip, capped to the grid tier.
        #expect(plain.maxDimension <= ThumbnailTier.grid.maxPixelSize)

        var bright = EditRecipe()
        bright.exposure = .init()
        bright.exposure?.exposure = 1.5
        let lit = try await VideoDevelop.editedPoster(for: asset, url: url, recipe: bright, log: nil, tier: .grid)
        let before = try Self.tilePixel(plain, 0.25, 0.5), after = try Self.tilePixel(lit, 0.25, 0.5)
        #expect(after.0 > before.0, "\(before) -> \(after)")

        // Left half only: a square-ish tile of the red half, no blue.
        var cropped = EditRecipe()
        var geometry = EditRecipe.Geometry()
        geometry.crop = NormalizedRect(x: 0, y: 0, width: 0.5, height: 1)
        cropped.geometry = geometry
        let half = try await VideoDevelop.editedPoster(for: asset, url: url, recipe: cropped, log: nil, tier: .grid)
        #expect(Double(half.pixelWidth) / Double(half.pixelHeight) < 1.0)
        for fx in [0.1, 0.5, 0.9] {
            let (r, _, b) = try Self.tilePixel(half, fx, 0.5)
            #expect(r > b, "x \(fx)")
        }
    }
}
