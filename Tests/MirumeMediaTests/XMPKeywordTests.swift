import Foundation
import ImageIO
import Testing
@testable import MirumeMedia

/// `dc:subject` keywords: the tag pipeline's file end. The rules under test
/// are the plan's — last-writer-wins on the keywords property alone, every
/// other property preserved, and set semantics throughout.
@Suite("XMP sidecar keywords")
struct XMPKeywordTests {
    func folder() throws -> (dir: URL, media: URL) {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("kw-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let media = dir.appendingPathComponent("P1000123.RW2")
        try Data((0..<4096).map { UInt8($0 % 251) }).write(to: media)
        return (dir, media)
    }

    /// A sidecar as another app might leave it: properties in three foreign
    /// namespaces, keywords included, develop settings included.
    func foreignSidecar(at url: URL) throws {
        let xml = """
        <x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
        <rdf:Description rdf:about="" xmlns:xmp="http://ns.adobe.com/xap/1.0/" xmlns:dc="http://purl.org/dc/elements/1.1/"
          xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/" xmlns:photosh="http://ns.adobe.com/photoshop/1.0/"
          xmp:Rating="4" crs:Exposure2012="+0.35" photosh:Urgency="4">
        <dc:subject><rdf:Bag><rdf:li>harbour</rdf:li><rdf:li>dusk</rdf:li></rdf:Bag></dc:subject>
        </rdf:Description></rdf:RDF></x:xmpmeta>
        """
        try Data(xml.utf8).write(to: url)
    }

    @Test("Write then read round-trips the set, order-insensitive")
    func roundTrip() throws {
        let (dir, media) = try folder()
        defer { try? FileManager.default.removeItem(at: dir) }

        #expect(try XMPSidecar.writeKeywords(["sunset", "trip 2024", "harbour"], for: media) == .written)
        #expect(try Set(XMPSidecar.keywords(for: media) ?? []) == ["sunset", "trip 2024", "harbour"])

        // The same set in another order, plus whitespace and a duplicate, is
        // unchanged — set semantics, not sequence.
        #expect(try XMPSidecar.writeKeywords(["harbour ", "trip 2024", "sunset", "harbour"], for: media) == .unchanged)
    }

    @Test("Keywords are nil without a sidecar, and an empty set never creates one")
    func absentIsNotEmpty() throws {
        let (dir, media) = try folder()
        defer { try? FileManager.default.removeItem(at: dir) }

        #expect(try XMPSidecar.keywords(for: media) == nil)
        #expect(try XMPSidecar.writeKeywords([], for: media) == .unchanged)
        #expect(!FileManager.default.fileExists(atPath: XMPSidecar.url(for: media).path))
    }

    @Test("Replacing keywords preserves every other property, foreign develop settings included")
    func replacesOnlyKeywords() throws {
        let (dir, media) = try folder()
        defer { try? FileManager.default.removeItem(at: dir) }
        let sidecar = dir.appendingPathComponent("P1000123.xmp")
        try foreignSidecar(at: sidecar)

        #expect(try XMPSidecar.writeKeywords(["sunset"], for: media) == .written)
        let metadata = try #require(try {
            CGImageMetadataCreateFromXMPData(try Data(contentsOf: sidecar) as CFData)
        }())
        // By enumeration, not by prefix path: `CopyStringValueWithPath` needs
        // the prefix registered, and "photosh" is nobody's to register here.
        var properties: [String: String] = [:]
        CGImageMetadataEnumerateTagsUsingBlock(metadata, nil, nil) { _, tag in
            let namespace = (CGImageMetadataTagCopyNamespace(tag) as String?) ?? ""
            let name = (CGImageMetadataTagCopyName(tag) as String?) ?? ""
            properties["\(namespace)|\(name)"] = (CGImageMetadataTagCopyValue(tag) as? String) ?? ""
            return true
        }
        #expect(properties["http://ns.adobe.com/xap/1.0/|Rating"] == "4")
        #expect(properties["http://ns.adobe.com/camera-raw-settings/1.0/|Exposure2012"] == "+0.35")
        #expect(properties["http://ns.adobe.com/photoshop/1.0/|Urgency"] == "4")
        #expect(try Set(XMPSidecar.keywords(for: media) ?? []) == ["sunset"])
        // Their settings, not ours: the develop state is untouched by a
        // keywords write.
        #expect(try XMPSidecar.developState(for: media) == .foreign)
    }

    @Test("An empty set removes the property; an already-empty sidecar is unchanged")
    func removal() throws {
        let (dir, media) = try folder()
        defer { try? FileManager.default.removeItem(at: dir) }
        let sidecar = dir.appendingPathComponent("P1000123.xmp")
        try foreignSidecar(at: sidecar)

        #expect(try XMPSidecar.writeKeywords([], for: media) == .written)
        #expect(try (XMPSidecar.keywords(for: media) ?? []) == [])
        #expect(CGImageMetadataCopyTagWithPath(try {
            try #require(CGImageMetadataCreateFromXMPData(try Data(contentsOf: sidecar) as CFData))
        }(), nil, "dc:subject" as CFString) == nil)

        #expect(try XMPSidecar.writeKeywords([], for: media) == .unchanged)
    }

    @Test("Bag, sequence and bare-string forms all read")
    func parsesForms() throws {
        let (dir, media) = try folder()
        defer { try? FileManager.default.removeItem(at: dir) }
        let sidecar = dir.appendingPathComponent("P1000123.xmp")

        try foreignSidecar(at: sidecar)  // Bag form
        #expect(try Set(XMPSidecar.keywords(for: media) ?? []) == ["harbour", "dusk"])

        let seq = """
        <x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
        <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/">
        <dc:subject><rdf:Seq><rdf:li>first</rdf:li><rdf:li>second</rdf:li></rdf:Seq></dc:subject>
        </rdf:Description></rdf:RDF></x:xmpmeta>
        """
        try Data(seq.utf8).write(to: sidecar)
        #expect(try Set(XMPSidecar.keywords(for: media) ?? []) == ["first", "second"])

        let bare = """
        <x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
        <rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/" dc:subject="solo"/>
        </rdf:RDF></x:xmpmeta>
        """
        try Data(bare.utf8).write(to: sidecar)
        #expect(try Set(XMPSidecar.keywords(for: media) ?? []) == ["solo"])
    }

    @Test("Keywords and develop settings write beside each other")
    func coexistsWithSettings() throws {
        let (dir, media) = try folder()
        defer { try? FileManager.default.removeItem(at: dir) }

        #expect(try XMPSidecar.writeKeywords(["sunset"], for: media) == .written)
        #expect(try XMPSidecar.writeDevelopSettings(["Exposure2012": .text("+0.50")], for: media) == .written)
        #expect(try XMPSidecar.developState(for: media) == .ours)
        #expect(try Set(XMPSidecar.keywords(for: media) ?? []) == ["sunset"])

        // And the reverse order: a settings write must keep the keywords.
        let (dir2, media2) = try folder()
        defer { try? FileManager.default.removeItem(at: dir2) }
        #expect(try XMPSidecar.writeDevelopSettings(["Exposure2012": .text("+0.50")], for: media2) == .written)
        #expect(try XMPSidecar.writeKeywords(["sunset"], for: media2) == .written)
        #expect(try XMPSidecar.developState(for: media2) == .ours)
        #expect(try Set(XMPSidecar.keywords(for: media2) ?? []) == ["sunset"])
    }
}