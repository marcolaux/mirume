import Testing
import Foundation
import CoreGraphics
import ImageIO
import UniformTypeIdentifiers
import MirumeCore
import MirumeDB
@testable import MirumeCoordinator

/// Knows a fixed set of files and nothing else.
private struct StubProvider: ExternalMetadataProvider {
    let known: [URL: FileMetadata]
    let asked: Asked

    actor Asked {
        var urls: [URL] = []
        func record(_ new: [URL]) { urls.append(contentsOf: new) }
    }

    func metadata(for urls: [URL]) async -> [URL: FileMetadata] {
        await asked.record(urls)
        return known.filter { urls.contains($0.key) }
    }
}

private func writeJPEG(to url: URL, seed: Int) throws {
    let w = 64 + seed, h = 48 + seed
    let ctx = try #require(CGContext(
        data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0,
        space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue
    ))
    ctx.setFillColor(CGColor(red: 0.2, green: 0.4, blue: 0.7, alpha: 1))
    ctx.fill(CGRect(x: 0, y: 0, width: w, height: h))
    let image = try #require(ctx.makeImage())
    let dest = try #require(CGImageDestinationCreateWithURL(
        url as CFURL, UTType.jpeg.identifier as CFString, 1, nil
    ))
    CGImageDestinationAddImage(dest, image, nil)
    _ = CGImageDestinationFinalize(dest)
}

@Suite struct ExternalMetadataProviderTests {
    /// Half the files are known to the provider; Pass B must read only the rest,
    /// and the grid must show the provider's dates for the known half.
    @Test func providedFilesAreNotReadByPassB() async throws {
        let base = URL(fileURLWithPath: NSTemporaryDirectory())
            .appendingPathComponent("mirume-ext-\(UUID().uuidString)")
        let root = base.appendingPathComponent("Shoot")
        let libraryDir = base.appendingPathComponent("Library")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: libraryDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: base) }

        var urls: [URL] = []
        for i in 0..<6 {
            let url = root.appendingPathComponent("IMG_\(1000 + i).jpg")
            try writeJPEG(to: url, seed: i)
            urls.append(url.standardizedFileURL)
        }

        let knownDate = Date(timeIntervalSince1970: 1_600_000_000)
        var known: [URL: FileMetadata] = [:]
        for url in urls.prefix(3) {
            var metadata = FileMetadata()
            metadata.captureDate = CaptureDate(date: knownDate, source: .exifOriginal, utcOffsetSeconds: 7200)
            metadata.cameraMake = "Immich"
            metadata.cameraModel = "Mirror"
            metadata.pixelWidth = 4000
            metadata.pixelHeight = 3000
            known[url] = metadata
        }
        let provider = StubProvider(known: known, asked: .init())

        let location = DatabaseLocation(directory: libraryDir)
        try location.prepare()
        let library = try LibraryDatabase(location: location)
        let coordinator = ScanCoordinator(library: library, externalMetadata: provider)

        var final: ScanCoordinator.Progress?
        for await event in await coordinator.ingest([root]) {
            if case .finished(let progress) = event { final = progress }
        }
        let progress = try #require(final)
        #expect(progress.metadataProvided == 3)
        #expect(progress.metadataRead == 3)
        #expect(progress.metadataFailed == 0)

        // Every displayable file was offered to the provider exactly once.
        let asked = await provider.asked.urls
        #expect(Set(asked.map(\.standardizedFileURL)) == Set(urls))
        #expect(asked.count == urls.count)

        let items = try await library.items(GridQuery())
        #expect(items.count == 6)
        for item in items {
            let provided = known[item.url.standardizedFileURL] != nil
            if provided {
                #expect(item.captureDate?.date == knownDate)
                #expect(item.captureDate?.source == .exifOriginal)
                #expect(item.cameraModel == "Mirror")
                #expect(item.pixelWidth == 4000)
            } else {
                #expect(item.cameraModel != "Mirror")
            }
        }
    }

    /// No provider is the plain scan, and a provider that knows nothing
    /// changes nothing but the count of questions asked.
    @Test func unknownFilesFallThroughToPassB() async throws {
        let base = URL(fileURLWithPath: NSTemporaryDirectory())
            .appendingPathComponent("mirume-ext-\(UUID().uuidString)")
        let root = base.appendingPathComponent("Shoot")
        let libraryDir = base.appendingPathComponent("Library")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        try FileManager.default.createDirectory(at: libraryDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: base) }
        for i in 0..<4 {
            try writeJPEG(to: root.appendingPathComponent("IMG_\(1000 + i).jpg"), seed: i)
        }

        let provider = StubProvider(known: [:], asked: .init())
        let location = DatabaseLocation(directory: libraryDir)
        try location.prepare()
        let library = try LibraryDatabase(location: location)
        let coordinator = ScanCoordinator(library: library, externalMetadata: provider)

        var final: ScanCoordinator.Progress?
        for await event in await coordinator.ingest([root]) {
            if case .finished(let progress) = event { final = progress }
        }
        let progress = try #require(final)
        #expect(progress.metadataProvided == 0)
        #expect(progress.metadataRead == 4)
        #expect(await provider.asked.urls.count == 4)
    }
}
