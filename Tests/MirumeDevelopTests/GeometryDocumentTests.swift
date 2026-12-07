import CoreGraphics
import CoreImage
import MirumeCore
import Testing
@testable import MirumeDevelop

@Suite("Geometry document hold")
struct GeometryDocumentTests {
    let frame = CGSize(width: 6192, height: 4128)

    func straightened(_ angle: Double) -> CGSize {
        var geometry = EditRecipe.Geometry()
        geometry.angle = angle
        return GeometryMath.outputSize(geometry, input: frame)
    }

    @Test func aStraightenKeepsTheShapeAcrossItsRange() {
        for angle in stride(from: -45.0, through: 45, by: 0.1) {
            #expect(GeometryMath.sameShape(straightened(angle), frame), "angle \(angle)")
        }
    }

    @Test func aStraightenDragHoldsTheDocument() {
        var shown: CGSize? = frame
        for angle in stride(from: 0.1, through: 12, by: 0.1) {
            shown = GeometryMath.heldDocument(current: shown, next: straightened(angle))
        }
        #expect(shown == frame)
    }

    @Test func aShapeChangeIsNotHeld() {
        let square = CGSize(width: 4128, height: 4128)
        #expect(GeometryMath.heldDocument(current: frame, next: square) == square)
        #expect(GeometryMath.heldDocument(current: nil, next: frame) == frame)
        #expect(GeometryMath.heldDocument(current: frame, next: nil) == nil)
    }

    @Test func theStretchFillsTheHeldDocument() {
        let picture = straightened(8)
        let factor = GeometryMath.fillFactor(picture: picture, document: frame)
        #expect(factor > 1)
        #expect(abs(Double(picture.width) * factor - Double(frame.width)) < 2)
        #expect(abs(Double(picture.height) * factor - Double(frame.height)) < 2)
        // Never past the document on either side.
        #expect(Double(picture.width) * factor <= Double(frame.width) + 1e-6)
        #expect(Double(picture.height) * factor <= Double(frame.height) + 1e-6)
    }

    @Test func noStretchWhenItFitsOrTheShapeDiffers() {
        #expect(GeometryMath.fillFactor(picture: frame, document: frame) == 1)
        #expect(GeometryMath.fillFactor(picture: CGSize(width: 4128, height: 4128), document: frame) == 1)
        #expect(GeometryMath.fillFactor(picture: .zero, document: frame) == 1)
    }

    private func cornersInsideRotatedFrame(_ rect: NormalizedRect, angle: Double, size: CGSize) -> Bool {
        let w = Double(size.width), h = Double(size.height)
        let t = angle * .pi / 180
        let cosT = cos(t), sinT = sin(t)
        let corners = [
            (rect.x, rect.y),
            (rect.x + rect.width, rect.y),
            (rect.x + rect.width, rect.y + rect.height),
            (rect.x, rect.y + rect.height),
        ]
        for (px, py) in corners {
            let cx = (px - 0.5) * w, cy = (py - 0.5) * h
            let u = cx * cosT + cy * sinT
            let v = -cx * sinT + cy * cosT
            if abs(u) > w / 2 + 1e-6 || abs(v) > h / 2 + 1e-6 { return false }
        }
        return true
    }

    @Test func rotatedCropNeverLeavesImageAcrossFullAngleRange() {
        let samples = [
            NormalizedRect(x: 0.0, y: 0.0, width: 0.8, height: 0.8),
            NormalizedRect(x: 0.1, y: 0.05, width: 0.9, height: 0.6),
            NormalizedRect(x: 0.35, y: 0.35, width: 0.3, height: 0.3),
            NormalizedRect(x: 0.0, y: 0.25, width: 1.0, height: 0.5),
        ]
        for crop in samples {
            let originalAspect = (crop.width * Double(frame.width)) / (crop.height * Double(frame.height))
            for angle in stride(from: -45.0, through: 45, by: 3) {
                let constrained = GeometryMath.constrainCrop(crop, angle: angle, size: frame)
                #expect(cornersInsideRotatedFrame(constrained, angle: angle, size: frame),
                        "crop \(crop) at \(angle)° escaped: \(constrained)")
                let constrainedAspect = (constrained.width * Double(frame.width)) / (constrained.height * Double(frame.height))
                #expect(abs(constrainedAspect - originalAspect) / originalAspect < 1e-6,
                        "aspect drifted at \(angle)°")
            }
        }
        // An interior crop that already fits stays untouched.
        let interior = NormalizedRect(x: 0.35, y: 0.35, width: 0.3, height: 0.3)
        let kept = GeometryMath.constrainCrop(interior, angle: 12, size: frame)
        #expect(abs(kept.x - interior.x) < 1e-9 && abs(kept.y - interior.y) < 1e-9
                && abs(kept.width - interior.width) < 1e-9 && abs(kept.height - interior.height) < 1e-9)
    }

    @Test func rotatedClipKeepsAnchorPinnedAndInsideFrame() {
        let size = CGSize(width: 3000, height: 2000)
        let anchor = CGPoint(x: 0.5, y: 0.5)
        let proposed = NormalizedRect(x: 0.5, y: 0.0, width: 0.5, height: 0.5)
        let clipped = GeometryMath.clipCropToRotatedFrame(proposed, anchor: anchor, angle: 20, size: size)
        #expect(cornersInsideRotatedFrame(clipped, angle: 20, size: size))
        #expect(abs(clipped.x - anchor.x) < 1e-9)
        #expect(abs(clipped.y + clipped.height - anchor.y) < 1e-9)
        #expect(clipped.width < proposed.width)
    }

    @Test func rotatedApplyHasNoSmearedCornersInCropModeAndOpaqueCornersWhenCropped() {
        let ctx = CIContext(options: [.cacheIntermediates: false])
        let srgb = CGColorSpace(name: CGColorSpace.sRGB)!
        let src = CIImage(color: CIColor(red: 0.4, green: 0.6, blue: 0.8, alpha: 1))
            .cropped(to: CGRect(x: 0, y: 0, width: 300, height: 200))

        // Crop-mode preview (crop == .full) must leave empty corners transparent, not smeared.
        var fullPreview = EditRecipe.Geometry()
        fullPreview.angle = 20
        fullPreview.crop = .full
        let previewOut = GeometryMath.apply(fullPreview, to: src)
        var cornerPx = [Float](repeating: 0, count: 4)
        cornerPx.withUnsafeMutableBytes { buf in
            ctx.render(previewOut, toBitmap: buf.baseAddress!, rowBytes: 16,
                       bounds: CGRect(x: 0, y: 0, width: 1, height: 1), format: .RGBAf, colorSpace: srgb)
        }
        #expect(cornerPx[3] < 0.01, "expected transparent empty corner in crop mode, got alpha \(cornerPx[3])")

        // Real rotated crop (including an off-center crop near the top edge) must be opaque at all 4 corners.
        for crop in [nil, NormalizedRect(x: 0.0, y: 0.0, width: 0.85, height: 0.75)] as [NormalizedRect?] {
            var g = EditRecipe.Geometry()
            g.angle = 15
            g.crop = crop
            let out = GeometryMath.apply(g, to: src)
            let w = Int(out.extent.width), h = Int(out.extent.height)
            for (x, y) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
                var px = [Float](repeating: 0, count: 4)
                px.withUnsafeMutableBytes { buf in
                    ctx.render(out, toBitmap: buf.baseAddress!, rowBytes: 16,
                               bounds: CGRect(x: x, y: y, width: 1, height: 1), format: .RGBAf, colorSpace: srgb)
                }
                #expect(px[3] > 0.99, "corner (\(x),\(y)) not opaque: alpha=\(px[3])")
            }
        }
    }
}
