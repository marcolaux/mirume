import Foundation
import Testing
@testable import MirumeMedia

/// The writer's temporary file sits beside the originals for the length of a
/// rename. Nothing of it may outlast a write, a crashed one's included.
@Suite("XMP sidecar temporary file")
struct XMPSidecarTemporaryTests {
    func folder() throws -> (dir: URL, media: URL) {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("xmp-tmp-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let media = dir.appendingPathComponent("P1000123.RW2")
        try Data((0..<4096).map { UInt8($0 % 251) }).write(to: media)
        return (dir, media)
    }

    @Test("A write leaves the media and its sidecar, and nothing else")
    func leavesNothingBehind() throws {
        let (dir, media) = try folder()
        defer { try? FileManager.default.removeItem(at: dir) }

        #expect(try XMPSidecar.writeKeywords(["sunset"], for: media) == .written)
        #expect(try XMPSidecar.writeKeywords(["sunset", "dusk"], for: media) == .written)

        let names = try FileManager.default.contentsOfDirectory(atPath: dir.path).sorted()
        #expect(names == ["P1000123.RW2", "P1000123.xmp"])
    }

    @Test("A crashed write's leftover is cleared by the next write of that sidecar")
    func clearsAStaleLeftover() throws {
        let (dir, media) = try folder()
        defer { try? FileManager.default.removeItem(at: dir) }
        let leftover = XMPSidecar.temporaryURL(for: XMPSidecar.url(for: media))
        try Data("half".utf8).write(to: leftover)
        let old = Date().addingTimeInterval(-XMPSidecar.staleTemporaryAge - 5)
        try FileManager.default.setAttributes([.modificationDate: old], ofItemAtPath: leftover.path)

        #expect(try XMPSidecar.writeKeywords(["sunset"], for: media) == .written)

        #expect(try XMPSidecar.keywords(for: media) == ["sunset"])
        #expect(!FileManager.default.fileExists(atPath: leftover.path))
    }

    @Test("A fresh temporary file is another writer's, and is left to it")
    func leavesALiveWriterAlone() throws {
        let (dir, media) = try folder()
        defer { try? FileManager.default.removeItem(at: dir) }
        let other = XMPSidecar.temporaryURL(for: XMPSidecar.url(for: media))
        try Data("theirs".utf8).write(to: other)

        #expect(throws: (any Error).self) { try XMPSidecar.writeKeywords(["sunset"], for: media) }

        #expect(try Data(contentsOf: other) == Data("theirs".utf8))
        #expect(!FileManager.default.fileExists(atPath: XMPSidecar.url(for: media).path))
    }
}
