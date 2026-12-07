import CoreGraphics
import Testing
@testable import MirumeDevelop

/// `DocumentSizing.resolve` — the viewer's one rule for the document's size,
/// pulled out of `ZoomableMediaView.update` so the shape defence is testable.
@Suite("Document sizing")
struct DocumentSizingTests {
    let mediaSize = CGSize(width: 100, height: 50)
    let assumedSize = CGSize(width: 1600, height: 1200)

    /// The regression this rule exists for (2026-10-13): a 2:3 portrait in
    /// split compare has a landscape document — the width is doubled — over a
    /// portrait preview, and the shape defence transposed it to 6048×8048.
    /// The drawn pair landed at ≈0.76× the chrome's layout, bottom-anchored,
    /// while the chrome drew over where the document should have been.
    @Test("Split's doubled document is not transposed against a portrait preview")
    func splitDocumentIsAuthoritative() {
        let document = CompareCompositor.documentSize(
            editedExtent: CGSize(width: 4024, height: 6048), mode: .split)
        let resolved = DocumentSizing.resolve(
            natural: document,
            preview: CGSize(width: 4024, height: 6048),
            naturalIsAuthoritative: true,
            mediaSize: mediaSize,
            assumedSize: assumedSize)
        #expect(resolved == CGSize(width: 8048, height: 6048))
    }

    /// The same protection for an orientation-flipping crop: a landscape crop
    /// of a portrait photo keeps its frame against the portrait preview
    /// underneath. This path was broken by the same defence before the
    /// develop document was made authoritative.
    @Test("A crop that turns the orientation keeps its frame")
    func cropDocumentIsAuthoritative() {
        let resolved = DocumentSizing.resolve(
            natural: CGSize(width: 6000, height: 4000),
            preview: CGSize(width: 4024, height: 6048),
            naturalIsAuthoritative: true,
            mediaSize: mediaSize,
            assumedSize: assumedSize)
        #expect(resolved == CGSize(width: 6000, height: 4000))
    }

    /// The defence's original job, kept: metadata that records the sensor
    /// where the picture is quarter-turned, so the preview — what is actually
    /// drawn — overrules the shape. Not the scale: the transposed size is the
    /// metadata's own dimensions swapped, never the preview's.
    @Test("Quarter-turned metadata still takes the preview's shape")
    func metadataIsSecondGuessed() {
        let resolved = DocumentSizing.resolve(
            natural: CGSize(width: 4000, height: 6000),
            preview: CGSize(width: 6000, height: 4000),
            naturalIsAuthoritative: false,
            mediaSize: mediaSize,
            assumedSize: assumedSize)
        #expect(resolved == CGSize(width: 6000, height: 4000))
    }

    @Test("Metadata that agrees with the preview is passed through")
    func agreeingMetadataIsUnchanged() {
        // Shape agrees, scale does not — the defence is shape-only.
        let resolved = DocumentSizing.resolve(
            natural: CGSize(width: 6000, height: 4000),
            preview: CGSize(width: 3000, height: 2000),
            naturalIsAuthoritative: false,
            mediaSize: mediaSize,
            assumedSize: assumedSize)
        #expect(resolved == CGSize(width: 6000, height: 4000))
    }

    /// The cascade under the rule: what was handed in wins, then the preview,
    /// then the last known media size, then the assumption.
    @Test("The preference order is handed-in, preview, media, assumption")
    func preferenceOrder() {
        let preview = CGSize(width: 3000, height: 2000)
        // No size handed in: the preview is what is drawn.
        #expect(DocumentSizing.resolve(
            natural: nil, preview: preview, naturalIsAuthoritative: false,
            mediaSize: mediaSize, assumedSize: assumedSize) == preview)
        // Nothing at all yet: the assumption, not a zero frame.
        #expect(DocumentSizing.resolve(
            natural: nil, preview: nil, naturalIsAuthoritative: false,
            mediaSize: .zero, assumedSize: assumedSize) == assumedSize)
        // A last known size outlives its source.
        #expect(DocumentSizing.resolve(
            natural: nil, preview: nil, naturalIsAuthoritative: false,
            mediaSize: mediaSize, assumedSize: assumedSize) == mediaSize)
    }
}