import CoreImage
import Foundation
import Testing
@testable import MirumeDevelop

/// The compare composite over synthetic patches: solid colours, sampled well
/// away from boundaries, so a swapped half or a bad fit cannot hide.
@Suite("Compare compositor")
struct CompareTests {
    let helper = DevelopEngineTests()

    static let red = SIMD3<Float>(0.8, 0.05, 0.05)
    static let green = SIMD3<Float>(0.05, 0.8, 0.05)

    /// The working-space colour at one pixel of the composite.
    func pixel(_ image: CIImage, at x: Int, _ y: Int) -> SIMD3<Float> {
        var out = [Float](repeating: 0, count: 4)
        out.withUnsafeMutableBytes { buffer in
            DevelopEngineTests.context.render(image, toBitmap: buffer.baseAddress!, rowBytes: 16,
                                              bounds: CGRect(x: x, y: y, width: 1, height: 1),
                                              format: .RGBAf, colorSpace: DevelopEngineTests.linear)
        }
        return SIMD3(out[0], out[1], out[2])
    }

    /// A flat non-square patch, the same bitmap path as `DevelopEngineTests.patch`
    /// — `CIImage(color:)`'s `CIColor` is sRGB-encoded, which a linear-space
    /// render would silently decode.
    func widePatch(_ rgb: SIMD3<Float>, width: Int, height: Int) -> CIImage {
        let pixels = [Float](repeating: 0, count: width * height * 4).enumerated().map { i, _ in
            [rgb.x, rgb.y, rgb.z, 1][i % 4]
        }
        let data = pixels.withUnsafeBufferPointer { Data(buffer: $0) }
        return CIImage(bitmapData: data, bytesPerRow: width * 16,
                       size: CGSize(width: width, height: height), format: .RGBAf,
                       colorSpace: DevelopEngineTests.linear)
    }

    func expect(_ got: SIMD3<Float>, _ want: SIMD3<Float>, _ note: String,
                sourceLocation: SourceLocation = #_sourceLocation) {
        // ±2/255 — a bitmap round trip, not a filter: any real drift is a bug.
        let close = (0..<3).allSatisfy { abs(got[$0] - want[$0]) < 2.5 / 255 }
        #expect(close, "\(note): got \(got), want \(want)", sourceLocation: sourceLocation)
    }

    @Test("Wipe at 0.5: original left of the divider, edited right of it")
    func wipeHalf() {
        let edited = helper.patch(Self.red.x, Self.red.y, Self.red.z)
        let original = helper.patch(Self.green.x, Self.green.y, Self.green.z)
        let out = CompareCompositor.composite(edited: edited, original: original,
                                              mode: .wipe, divider: 0.5)
        #expect(out.extent.width == 8 && out.extent.height == 8)
        expect(pixel(out, at: 2, 4), Self.green, "left half midpoint")
        expect(pixel(out, at: 6, 4), Self.red, "right half midpoint")
        expect(pixel(out, at: 2, 1), Self.green, "left half near the bottom edge, still original")
    }

    @Test("Wipe at the ends is all one side")
    func wipeEnds() {
        let edited = helper.patch(Self.red.x, Self.red.y, Self.red.z)
        let original = helper.patch(Self.green.x, Self.green.y, Self.green.z)
        let allEdited = CompareCompositor.composite(edited: edited, original: original,
                                                    mode: .wipe, divider: 0)
        expect(pixel(allEdited, at: 2, 4), Self.red, "divider 0, left")
        expect(pixel(allEdited, at: 6, 4), Self.red, "divider 0, right")
        let allOriginal = CompareCompositor.composite(edited: edited, original: original,
                                                      mode: .wipe, divider: 1)
        expect(pixel(allOriginal, at: 2, 4), Self.green, "divider 1, left")
        expect(pixel(allOriginal, at: 6, 4), Self.green, "divider 1, right")
    }

    @Test("Wipe with a wider original: it is fitted, not stretched into both axes")
    func wipeFitted() {
        // A 16×8 original fitted onto an 8×8 edit scales to 8 wide × 4 tall,
        // centred: the strip's middle is original, its top and bottom bands are
        // edited showing through.
        let edited = helper.patch(Self.red.x, Self.red.y, Self.red.z)
        let wide = widePatch(Self.green, width: 16, height: 8)
        let out = CompareCompositor.composite(edited: edited, original: wide,
                                              mode: .wipe, divider: 0.5)
        expect(pixel(out, at: 2, 4), Self.green, "centre of the fitted strip")
        expect(pixel(out, at: 2, 1), Self.red, "below the fitted strip, edited shows")
        expect(pixel(out, at: 2, 6), Self.red, "above the fitted strip, edited shows")
        expect(pixel(out, at: 6, 4), Self.red, "right of the divider, edited")
    }

    @Test("Split: original left, edited right, document width doubled")
    func split() {
        let edited = helper.patch(Self.red.x, Self.red.y, Self.red.z)
        let original = helper.patch(Self.green.x, Self.green.y, Self.green.z)
        let out = CompareCompositor.composite(edited: edited, original: original,
                                              mode: .split, divider: 0.5)
        #expect(out.extent.width == 16 && out.extent.height == 8)
        expect(pixel(out, at: 2, 4), Self.green, "left half")
        expect(pixel(out, at: 10, 4), Self.red, "right half")
        let size = CompareCompositor.documentSize(editedExtent: CGSize(width: 8, height: 8),
                                                  mode: .split)
        #expect(size.width == 16 && size.height == 8)
        #expect(CompareCompositor.documentSize(editedExtent: CGSize(width: 8, height: 8), mode: .wipe)
            == CGSize(width: 8, height: 8))
        #expect(CompareCompositor.documentSize(editedExtent: CGSize(width: 8, height: 8), mode: .off)
            == CGSize(width: 8, height: 8))
    }

    @Test("Off passes the edited image through unchanged")
    func off() {
        let edited = helper.patch(Self.red.x, Self.red.y, Self.red.z)
        let original = helper.patch(Self.green.x, Self.green.y, Self.green.z)
        let out = CompareCompositor.composite(edited: edited, original: original,
                                              mode: .off, divider: 0.5)
        #expect(out.extent == edited.extent)
        expect(pixel(out, at: 2, 4), Self.red, "left")
        expect(pixel(out, at: 6, 4), Self.red, "right")
    }

    @Test("The coverage probe tells the wipe when the fitted original fills the extent")
    func covers() {
        // The fast path's decision, so it is tested like the canvas uses it:
        // fit first, then ask. Same aspect covers; a keystone-mismatched one
        // letterboxes and must keep the edited picture underneath.
        let extent = CGRect(x: 0, y: 0, width: 8, height: 8)
        let square = CompareCompositor.fitted(
            original: helper.patch(Self.green.x, Self.green.y, Self.green.z), onto: extent)
        #expect(CompareCompositor.covers(fitted: square, extent: extent))

        let wide = widePatch(Self.green, width: 16, height: 8)
        let fitted = CompareCompositor.fitted(original: wide, onto: extent)
        #expect(!CompareCompositor.covers(fitted: fitted, extent: extent))
    }

    // MARK: - Placement against the chrome

    /// The composite the canvas draws, placed the way `DevelopCanvas.render`'s
    /// `place` does, must land exactly on the rect the compare chrome draws
    /// over — for every mode, not just split. The user's split compare once
    /// drew the pair at ~0.76× the chrome's layout (2026-10-13); this is the
    /// check that the two independent mappings of a document point to device
    /// pixels still agree. The formulas are deliberately written out twice,
    /// from their own sources:
    ///
    /// - the chrome (`DevelopCompareOverlayView.geometry` via the scroll
    ///   view's `convert`): document bounds × magnification × backing, offset
    ///   by the clip view's centring origin — a document point `p` sits at
    ///   `(p − origin) × mag × backing` in device pixels;
    /// - the canvas (`DevelopCanvas.render`): developed pixels × `k`, then
    ///   `−origin × mag × backing`, where `k = deviceScale / developed.scale`
    ///   and the composite is the developed image at `applied` pixels per
    ///   document point (split doubles its width).
    ///
    /// A portrait document smaller than the viewport, at fit — the case the
    /// bug report described — plus the engine's power-of-two snap-up
    /// (`DevelopSource.image`: 0.174 → 0.25) so `k` is a real reduction, not 1.
    @Test("Placed composite lands on the chrome's document rect (portrait at fit)")
    func placedExtentMatchesChromeRect() {
        // A 2:3 portrait RAW and the window's viewer area, both in the numbers
        // of the bug report (2026-10-13): document 4024×6048, clip 1490×1054,
        // backing 1.
        let editedWidth: CGFloat = 4024, editedHeight: CGFloat = 6048
        let clip = CGSize(width: 1490, height: 1054)
        let backing: CGFloat = 1

        for mode in [CompareMode.off, .split, .wipe] {
            // The scroll view's state: the model doubled the document for split
            // (`DevelopModel.updateDocumentSize`), the clip view fit it and
            // centred what shows (negative origins, `CenteringClipView`).
            let document = CompareCompositor.documentSize(
                editedExtent: CGSize(width: editedWidth, height: editedHeight), mode: mode)
            let mag = min(clip.width / document.width, clip.height / document.height)
            let visible = CGSize(width: clip.width / mag, height: clip.height / mag)
            let origin = CGPoint(x: (document.width - visible.width) / 2,
                                 y: (document.height - visible.height) / 2)

            // What the chrome draws over: the document's rect in device
            // pixels. `convert` from the document view scales by magnification
            // and shifts by the centring origin.
            let chrome = CGRect(
                x: -origin.x * mag * backing,
                y: -origin.y * mag * backing,
                width: document.width * mag * backing,
                height: document.height * mag * backing)

            // What the canvas draws: the developed picture at the engine's
            // snapped scale (0.174 → 0.25), composited in document space, then
            // placed — scale by k, translate by the same origin the chrome
            // uses. Lazy CIImages: this is extent arithmetic, no rendering.
            let applied: CGFloat = 0.25
            let k = mag * backing / applied
            let devW = editedWidth * applied, devH = editedHeight * applied
            let edited = CIImage(color: .red).cropped(to: CGRect(x: 0, y: 0, width: devW, height: devH))
            let original = CIImage(color: .green).cropped(to: CGRect(x: 0, y: 0, width: devW / 2, height: devH / 2))
            let composite = CompareCompositor.composite(edited: edited, original: original,
                                                        mode: mode, divider: 0.5)
            let placed = composite
                .transformed(by: CGAffineTransform(scaleX: k, y: k))
                .transformed(by: CGAffineTransform(
                    translationX: -origin.x * mag * backing,
                    y: -origin.y * mag * backing))
                .extent

            // A placement disagreement is the whole bug: the drawn pair meets
            // where the chrome's separator is. Core Image snaps a transformed
            // image's extent to whole pixels (each edge moves <1), so a
            // placed edge is allowed one pixel of that quantization against
            // the chrome's fractional rect — anything further is a real
            // disagreement (the reported bug was ≥250 px on every edge).
            for (name, got, want) in [
                ("minX", placed.minX, chrome.minX), ("minY", placed.minY, chrome.minY),
                ("maxX", placed.maxX, chrome.maxX), ("maxY", placed.maxY, chrome.maxY),
            ] {
                #expect(abs(got - want) < 1,
                        "\(mode) \(name): placed \(got), chrome \(want)")
            }
        }
    }
}