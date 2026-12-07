import CryptoKit
import Foundation
import ImageIO
import Testing
@testable import MirumeMedia

@Suite("XMP sidecar")
struct XMPSidecarTests {
    /// A folder with one fake RAW in it, removed afterwards by the caller.
    func folder() throws -> (dir: URL, media: URL) {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("xmp-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let media = dir.appendingPathComponent("P1000123.RW2")
        try Data((0..<4096).map { UInt8($0 % 251) }).write(to: media)
        return (dir, media)
    }

    func fingerprint(_ url: URL) throws -> (String, Date) {
        let data = try Data(contentsOf: url)
        let date = try url.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate ?? .distantPast
        return (SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined(), date)
    }

    /// A sidecar as Lightroom might leave it: a rating, keywords and,
    /// optionally, its own develop settings.
    func lightroomSidecar(at url: URL, crs: Bool) throws {
        let crsPart = crs ? #" crs:Exposure2012="+0.35" crs:Version="16.0""# : ""
        let xml = """
        <x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
        <rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:dc="http://purl.org/dc/elements/1.1/"
          xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" xmp:Rating="4"\(crsPart)>
        <dc:subject><rdf:Bag><rdf:li>harbour</rdf:li><rdf:li>dusk</rdf:li></rdf:Bag></dc:subject>
        </rdf:Description></rdf:RDF></x:xmpmeta>
        """
        try Data(xml.utf8).write(to: url)
    }

    func read(_ url: URL) throws -> CGImageMetadata {
        try #require(CGImageMetadataCreateFromXMPData(try Data(contentsOf: url) as CFData))
    }

    let settings: [String: XMPSidecar.Value] = [
        "Exposure2012": .text("+0.50"),
        "ToneCurvePV2012": .list(["0, 0", "128, 140", "255, 255"]),
    ]

    @Test("A new sidecar holds our settings, and the media is untouched")
    func writesNew() throws {
        let (dir, media) = try folder()
        defer { try? FileManager.default.removeItem(at: dir) }
        let before = try fingerprint(media)

        #expect(try XMPSidecar.writeDevelopSettings(settings, for: media) == .written)
        let sidecar = dir.appendingPathComponent("P1000123.xmp")
        #expect(FileManager.default.fileExists(atPath: sidecar.path))
        #expect(try XMPSidecar.developState(for: media) == .ours)
        #expect(try XMPSidecar.writeDevelopSettings(settings, for: media) == .unchanged)
        #expect(try fingerprint(media) == before)
        let leftovers = try FileManager.default.contentsOfDirectory(atPath: dir.path).filter { $0.hasPrefix(".") }
        #expect(leftovers.isEmpty)
    }

    @Test("Foreign properties survive our writes and our removal")
    func keepsForeign() throws {
        let (dir, media) = try folder()
        defer { try? FileManager.default.removeItem(at: dir) }
        let sidecar = dir.appendingPathComponent("P1000123.xmp")
        try lightroomSidecar(at: sidecar, crs: false)

        #expect(try XMPSidecar.writeDevelopSettings(settings, for: media) == .written)
        var metadata = try read(sidecar)
        #expect(CGImageMetadataCopyStringValueWithPath(metadata, nil, "xmp:Rating" as CFString) as String? == "4")
        let keywords = CGImageMetadataCopyTagWithPath(metadata, nil, "dc:subject" as CFString)
        #expect((keywords.flatMap { CGImageMetadataTagCopyValue($0) as? [CGImageMetadataTag] })?.count == 2)

        #expect(try XMPSidecar.writeDevelopSettings([:], for: media) == .written)
        metadata = try read(sidecar)
        #expect(CGImageMetadataCopyStringValueWithPath(metadata, nil, "xmp:Rating" as CFString) as String? == "4")
        #expect(try XMPSidecar.developState(for: media) == .none)
    }

    @Test("Lightroom's own develop settings are never overwritten")
    func refusesForeign() throws {
        let (dir, media) = try folder()
        defer { try? FileManager.default.removeItem(at: dir) }
        let sidecar = dir.appendingPathComponent("P1000123.xmp")
        try lightroomSidecar(at: sidecar, crs: true)
        let before = try Data(contentsOf: sidecar)

        #expect(try XMPSidecar.developState(for: media) == .foreign)
        #expect(try XMPSidecar.writeDevelopSettings(settings, for: media) == .refusedForeign)
        #expect(try XMPSidecar.writeDevelopSettings([:], for: media) == .refusedForeign)
        #expect(try Data(contentsOf: sidecar) == before)
    }

    @Test("Settings changed in Lightroom after ours become Lightroom's")
    func noticesLaterEdit() throws {
        let (dir, media) = try folder()
        defer { try? FileManager.default.removeItem(at: dir) }
        #expect(try XMPSidecar.writeDevelopSettings(settings, for: media) == .written)
        let sidecar = dir.appendingPathComponent("P1000123.xmp")
        var xml = try String(contentsOf: sidecar, encoding: .utf8)
        xml = xml.replacingOccurrences(of: "+0.50", with: "+1.20")
        try Data(xml.utf8).write(to: sidecar)

        #expect(try XMPSidecar.developState(for: media) == .foreign)
        #expect(try XMPSidecar.writeDevelopSettings(settings, for: media) == .refusedForeign)
    }

    @Test("An existing IMG.RW2.xmp is the sidecar used")
    func fullNaming() throws {
        let (dir, media) = try folder()
        defer { try? FileManager.default.removeItem(at: dir) }
        let full = dir.appendingPathComponent("P1000123.RW2.xmp")
        try lightroomSidecar(at: full, crs: false)
        #expect(XMPSidecar.url(for: media) == full)
        #expect(try XMPSidecar.writeDevelopSettings(settings, for: media) == .written)
        #expect(!FileManager.default.fileExists(atPath: dir.appendingPathComponent("P1000123.xmp").path))
    }
}
