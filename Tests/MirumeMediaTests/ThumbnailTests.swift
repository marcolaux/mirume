import Testing
import Foundation
import CoreGraphics
import ImageIO
import AVFoundation
import UniformTypeIdentifiers
import MirumeCore
@testable import MirumeMedia

/// Writes a solid-colour JPEG of the given size to a temporary file.
private func makeTestJPEG(width: Int, height: Int) throws -> URL {
    let cs = CGColorSpaceCreateDeviceRGB()
    guard let ctx = CGContext(
        data: nil, width: width, height: height,
        bitsPerComponent: 8, bytesPerRow: 0, space: cs,
        bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue
    ) else { throw ThumbnailError.encodingFailed(URL(fileURLWithPath: "/")) }

    ctx.setFillColor(CGColor(red: 0.2, green: 0.5, blue: 0.8, alpha: 1))
    ctx.fill(CGRect(x: 0, y: 0, width: width, height: height))
    guard let image = ctx.makeImage() else {
        throw ThumbnailError.thumbnailGenerationFailed(URL(fileURLWithPath: "/"))
    }

    let url = URL(fileURLWithPath: NSTemporaryDirectory())
        .appendingPathComponent("mirume-test-\(UUID().uuidString).jpg")
    guard let dest = CGImageDestinationCreateWithURL(url as CFURL, UTType.jpeg.identifier as CFString, 1, nil) else {
        throw ThumbnailError.encodingFailed(url)
    }
    CGImageDestinationAddImage(dest, image, nil)
    guard CGImageDestinationFinalize(dest) else { throw ThumbnailError.encodingFailed(url) }
    return url
}

@Suite("Image thumbnails")
struct ImageThumbnailerTests {
    @Test("Grid thumbnail is bounded by the tier's max pixel size")
    func gridThumbnailIsDownsampled() throws {
        let source = try makeTestJPEG(width: 4000, height: 3000)
        defer { try? FileManager.default.removeItem(at: source) }

        let thumb = try ImageThumbnailer().thumbnail(for: source, kind: .photo, tier: .grid)

        #expect(thumb.maxDimension <= ThumbnailTier.grid.maxPixelSize)
        #expect(thumb.maxDimension > 0)
        #expect(!thumb.data.isEmpty)
        #expect(thumb.format == .jpeg)
    }

    @Test("Aspect ratio survives downsampling")
    func aspectRatioPreserved() throws {
        let source = try makeTestJPEG(width: 4000, height: 2000)
        defer { try? FileManager.default.removeItem(at: source) }

        let thumb = try ImageThumbnailer().thumbnail(for: source, kind: .photo, tier: .grid)
        let ratio = Double(thumb.pixelWidth) / Double(thumb.pixelHeight)
        #expect(abs(ratio - 2.0) < 0.05)
    }

    @Test("Loupe tier produces a larger image than the grid tier")
    func loupeIsLarger() throws {
        let source = try makeTestJPEG(width: 4000, height: 3000)
        defer { try? FileManager.default.removeItem(at: source) }

        let t = ImageThumbnailer()
        let grid = try t.thumbnail(for: source, kind: .photo, tier: .grid)
        let loupe = try t.thumbnail(for: source, kind: .photo, tier: .loupe)
        #expect(loupe.maxDimension > grid.maxDimension)
        #expect(loupe.format == .heic)
    }

    @Test("A source that cannot be opened throws rather than crashing")
    func missingFileThrows() {
        let missing = URL(fileURLWithPath: "/nonexistent/\(UUID().uuidString).jpg")
        #expect(throws: ThumbnailError.self) {
            try ImageThumbnailer().thumbnail(for: missing, kind: .photo, tier: .grid)
        }
    }

    @Test("Video files are refused by the still thumbnailer")
    func rejectsNonStills() throws {
        let source = try makeTestJPEG(width: 100, height: 100)
        defer { try? FileManager.default.removeItem(at: source) }
        #expect(throws: ThumbnailError.self) {
            try ImageThumbnailer().thumbnail(for: source, kind: .video, tier: .grid)
        }
    }
}

@Suite("Video poster frames")
struct VideoThumbnailerTests {
    @Test("Poster time is never zero — cameras start on black or a slate")
    func posterNeverAtZero() {
        let d = CMTime(seconds: 60, preferredTimescale: 600)
        let t = VideoThumbnailer.posterTime(forDuration: d)
        #expect(CMTimeGetSeconds(t) > 0)
    }

    @Test("Poster time is clamped to a cheap early window")
    func posterIsClamped() {
        // 10% of an hour would be six minutes in — a very expensive seek over
        // a network volume for no benefit.
        let long = CMTime(seconds: 3600, preferredTimescale: 600)
        #expect(CMTimeGetSeconds(VideoThumbnailer.posterTime(forDuration: long)) <= 3.0)

        let short = CMTime(seconds: 2, preferredTimescale: 600)
        let t = VideoThumbnailer.posterTime(forDuration: short)
        #expect(CMTimeGetSeconds(t) > 0)
        #expect(CMTimeGetSeconds(t) < 2)
    }

    @Test("Invalid or zero duration still yields a usable time")
    func degenerateDuration() {
        #expect(CMTimeGetSeconds(VideoThumbnailer.posterTime(forDuration: .zero)) > 0)
        #expect(CMTimeGetSeconds(VideoThumbnailer.posterTime(forDuration: .invalid)) > 0)
    }
}

@Suite("Log profile policy")
struct LogPolicyTests {
    @Test("Medium and high confidence auto-apply; low does not")
    func autoApplyPolicy() {
        #expect(LogConfidence.high.appliesAutomatically)
        #expect(LogConfidence.medium.appliesAutomatically)
        #expect(!LogConfidence.low.appliesAutomatically)
    }

    @Test("Medium confidence is badged so a wrong guess is visible")
    func badgePolicy() {
        // Auto-correcting a genuinely Rec.709 clip looks crushed; the badge is
        // what makes that one click from being fixed.
        #expect(LogConfidence.medium.showsBadge)
        #expect(!LogConfidence.high.showsBadge)
    }

    @Test("Every profile has a display name for the badge")
    func displayNames() {
        for profile in LogProfile.allCases {
            #expect(!profile.displayName.isEmpty)
        }
    }
}
