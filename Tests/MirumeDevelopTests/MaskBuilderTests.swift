import CoreImage
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

@Suite("Mask builder")
struct MaskBuilderTests {
    static let context = CIContext(options: [.cacheIntermediates: false])
    let source = DevelopSource(stillImage: CIImage(color: .gray).cropped(to: CGRect(x: 0, y: 0, width: 600, height: 400)))

    func build(_ components: [EditRecipe.MaskComponent], feather: Double = 0, scale: Double = 0.5) -> CIImage {
        MaskBuilder.image(.init(components: components, feather: feather), source: source, lens: nil, scale: scale)
    }

    /// Grey level at a normalised, top-left point.
    func value(_ mask: CIImage, _ x: Double, _ y: Double) -> Float {
        var out = [Float](repeating: 0, count: 4)
        let e = mask.extent
        let px = (e.minX + x * e.width).rounded(.down), py = (e.minY + (1 - y) * e.height).rounded(.down)
        Self.context.render(mask, toBitmap: &out, rowBytes: 16,
                            bounds: CGRect(x: min(px, e.maxX - 1), y: min(py, e.maxY - 1), width: 1, height: 1),
                            format: .RGBAf, colorSpace: nil)
        return out[0]
    }

    @Test("At render scale, origin zero")
    func extent() {
        let mask = build([.init(.full)])
        #expect(mask.extent == CGRect(x: 0, y: 0, width: 300, height: 200))
        #expect(value(mask, 0.5, 0.5) > 0.99)
    }

    @Test("A linear gradient runs from its start (full) to its end (none), top-left coordinates")
    func linear() {
        let mask = build([.init(.linear(.init(start: .init(x: 0.5, y: 0.1), end: .init(x: 0.5, y: 0.6))))])
        #expect(value(mask, 0.5, 0.05) > 0.98)
        #expect(value(mask, 0.5, 0.9) < 0.02)
        let mid = value(mask, 0.5, 0.35)
        #expect(mid > 0.3 && mid < 0.7, "\(mid)")
    }

    @Test("A radial gradient is full inside, nothing outside; inverted, the reverse")
    func radial() {
        let ellipse = EditRecipe.MaskShape.radial(.init(center: .init(x: 0.3, y: 0.4), radiusX: 0.15, radiusY: 0.08, feather: 20))
        let mask = build([.init(ellipse)])
        #expect(value(mask, 0.3, 0.4) > 0.98)
        #expect(value(mask, 0.8, 0.8) < 0.02)
        // Narrow vertically: 0.15 of the long edge (600) is 90 px, 0.08 is 48 px.
        #expect(value(mask, 0.3, 0.4 + 0.2) < 0.02)
        #expect(value(mask, 0.3 + 0.12, 0.4) > 0.3)
        let inverted = build([.init(ellipse, isInverted: true)])
        #expect(value(inverted, 0.3, 0.4) < 0.02 && value(inverted, 0.8, 0.8) > 0.98)
    }

    @Test("Subtract and intersect combine in order")
    func modes() {
        let top = EditRecipe.MaskShape.linear(.init(start: .init(x: 0, y: 0.45), end: .init(x: 0, y: 0.55)))
        let left = EditRecipe.MaskShape.linear(.init(start: .init(x: 0.45, y: 0), end: .init(x: 0.55, y: 0)))
        let minus = build([.init(.full), .init(top, mode: .subtract)])
        #expect(value(minus, 0.5, 0.1) < 0.02 && value(minus, 0.5, 0.9) > 0.98)
        let both = build([.init(top), .init(left, mode: .intersect)])
        #expect(value(both, 0.1, 0.1) > 0.98)
        #expect(value(both, 0.9, 0.1) < 0.02 && value(both, 0.1, 0.9) < 0.02)
        #expect(value(build([.init(top, mode: .subtract)]), 0.5, 0.1) < 0.02)
    }

    @Test("Feather softens a hard edge")
    func feather() {
        let half = EditRecipe.MaskShape.linear(.init(start: .init(x: 0.499, y: 0), end: .init(x: 0.501, y: 0)))
        let hard = build([.init(half)])
        let soft = build([.init(half)], feather: 50)
        #expect(value(hard, 0.45, 0.5) > 0.98)
        // sigma = 0.5 × 0.04 × 300 px = 6 px; 4.5 px from the edge is inside it.
        #expect(value(soft, 0.485, 0.5) < 0.9)
    }

    @Test("A component's own feather softens it alone; the others stay sharp")
    func componentFeather() {
        // Left half, hard; right half (added), soft. Their seam is at x 0.5.
        let left = EditRecipe.MaskShape.linear(.init(start: .init(x: 0.499, y: 0), end: .init(x: 0.501, y: 0)))
        let top = EditRecipe.MaskShape.linear(.init(start: .init(x: 0, y: 0.499), end: .init(x: 0, y: 0.501)))
        let mask = build([.init(left), .init(top, feather: 50)])
        // The left half's bottom edge is the picture's edge: nothing soft there.
        #expect(value(mask, 0.25, 0.9) > 0.98)
        // The top half's lower edge, right of the seam, is soft: 4.5 px inside it.
        #expect(value(mask, 0.75, 0.485) < 0.9)
        #expect(value(mask, 0.75, 0.3) > 0.98)
        // And the left half's own vertical seam stays hard below the top half.
        #expect(value(mask, 0.49, 0.75) > 0.98)
        #expect(value(mask, 0.52, 0.75) < 0.02)
    }

    @Test("A feathered component's bounds grow by its blur")
    func componentFeatherBounds() throws {
        let dot = EditRecipe.MaskShape.radial(.init(center: .init(x: 0.5, y: 0.5), radiusX: 0.05, radiusY: 0.05, feather: 0))
        let extent = CGRect(x: 0, y: 0, width: 600, height: 400)
        let t = try #require(MaskBuilder.bounds(.init(components: [.init(dot)]), extent: extent))
        let g = try #require(MaskBuilder.bounds(.init(components: [.init(dot, feather: 50)]), extent: extent))
        // 3 sigma = 3 × 0.5 × 0.04 × 600 = 36 px on each side.
        #expect(abs((g.width - t.width) - 72) < 1)
        #expect(abs((g.height - t.height) - 72) < 1)
    }
}
