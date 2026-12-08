import Foundation
import ImageIO
import MirumeCore
import MirumeMedia
import Testing

@Suite("XMP sidecar ratings, color labels & lr:hierarchicalSubject")
struct XMPRatingAndHierarchicalTagTests {

    private func makeTempDir() throws -> URL {
        let dir = FileManager.default.temporaryDirectory
            .appending(path: "mirume-xmp-rating-\(UUID().uuidString)", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    @Test("Writes and reads xmp:Rating and xmp:Label without losing existing properties")
    func ratingAndLabelRoundTrip() throws {
        let dir = try makeTempDir()
        defer { try? FileManager.default.removeItem(at: dir) }

        let media = dir.appending(path: "IMG_1001.ARW")
        try Data("fake-raw".utf8).write(to: media)

        // Empty rating never creates a sidecar.
        let emptyOutcome = try XMPSidecar.writeRating(Rating(), for: media)
        #expect(emptyOutcome == .unchanged)
        #expect(!FileManager.default.fileExists(atPath: XMPSidecar.url(for: media).path))

        // Write keywords first, then rating + color label — both survive together.
        try XMPSidecar.writeKeywords(["Street", "Tokyo"], for: media)
        let writeOutcome = try XMPSidecar.writeRating(
            Rating(stars: 4, isRejected: false, label: ColorLabel.green.xmpName),
            for: media
        )
        #expect(writeOutcome == .written)

        let meta = try #require(try XMPSidecar.readMetadata(for: media))
        #expect(meta.rating == 4)
        #expect(meta.label == "Green")
        #expect(Set(meta.keywords ?? []) == Set(["Street", "Tokyo"]))

        // Writing the exact same rating is a no-op.
        let sameOutcome = try XMPSidecar.writeRating(
            Rating(stars: 4, isRejected: false, label: "Green"),
            for: media
        )
        #expect(sameOutcome == .unchanged)

        // Rejected writes -1 and keeps label.
        try XMPSidecar.writeRating(Rating(stars: nil, isRejected: true, label: "Red"), for: media)
        let rejectedMeta = try #require(try XMPSidecar.readMetadata(for: media))
        #expect(rejectedMeta.rating == -1)
        #expect(rejectedMeta.label == "Red")

        // Clearing removes xmp:Rating and xmp:Label while keeping dc:subject.
        try XMPSidecar.writeRating(Rating(), for: media)
        let clearedMeta = try #require(try XMPSidecar.readMetadata(for: media))
        #expect(clearedMeta.rating == nil)
        #expect(clearedMeta.label == nil)
        #expect(Set(clearedMeta.keywords ?? []) == Set(["Street", "Tokyo"]))
    }

    @Test("Normalizes German and English Lightroom/Capture One color labels on read")
    func colorLabelNormalization() throws {
        let dir = try makeTempDir()
        defer { try? FileManager.default.removeItem(at: dir) }

        let media = dir.appending(path: "IMG_1002.CR3")
        try Data("fake-raw".utf8).write(to: media)
        let sidecar = dir.appending(path: "IMG_1002.xmp")
        let xmp = """
        <x:xmpmeta xmlns:x="adobe:ns:meta/">
         <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
          <rdf:Description rdf:about=""
            xmlns:xmp="http://ns.adobe.com/xap/1.0/"
            xmp:Rating="5"
            xmp:Label="Grün"/>
         </rdf:RDF>
        </x:xmpmeta>
        """
        try Data(xmp.utf8).write(to: sidecar)

        let meta = try #require(try XMPSidecar.readMetadata(for: media))
        #expect(meta.rating == 5)
        #expect(meta.label == "Green")
        #expect(ColorLabel(xmpLabel: "Lila") == .purple)
        #expect(ColorLabel(xmpLabel: "Rot") == .red)
        #expect(ColorLabel(captureOneIndex: 7) == .purple)
    }

    @Test("Keeps lr:hierarchicalSubject synchronized when updating dc:subject keywords")
    func hierarchicalSubjectSync() throws {
        let dir = try makeTempDir()
        defer { try? FileManager.default.removeItem(at: dir) }

        let media = dir.appending(path: "IMG_1003.RAF")
        try Data("fake-raw".utf8).write(to: media)
        let sidecar = dir.appending(path: "IMG_1003.xmp")
        let xmp = """
        <x:xmpmeta xmlns:x="adobe:ns:meta/">
         <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
          <rdf:Description rdf:about=""
            xmlns:dc="http://purl.org/dc/elements/1.1/"
            xmlns:lr="http://ns.adobe.com/lightroom/1.0/">
           <dc:subject>
            <rdf:Bag>
             <rdf:li>Berlin</rdf:li>
             <rdf:li>Night</rdf:li>
            </rdf:Bag>
           </dc:subject>
           <lr:hierarchicalSubject>
            <rdf:Bag>
             <rdf:li>Europe|Germany|Berlin</rdf:li>
             <rdf:li>Time|Night</rdf:li>
            </rdf:Bag>
           </lr:hierarchicalSubject>
          </rdf:Description>
         </rdf:RDF>
        </x:xmpmeta>
        """
        try Data(xmp.utf8).write(to: sidecar)

        // Remove "Night", keep "Berlin", add "Architecture".
        let outcome = try XMPSidecar.writeKeywords(["Berlin", "Architecture"], for: media)
        #expect(outcome == .written)

        let updatedData = try Data(contentsOf: sidecar)
        let text = String(decoding: updatedData, as: UTF8.self)
        #expect(text.contains("Europe|Germany|Berlin"))
        #expect(!text.contains("Time|Night"))
        #expect(text.contains("Architecture"))
    }
}
