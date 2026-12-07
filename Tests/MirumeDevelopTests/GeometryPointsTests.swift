import CoreImage
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

@Suite("Geometry points")
struct GeometryPointsTests {
    static let context = CIContext(options: [.cacheIntermediates: false])
    let frame = CGSize(width: 240, height: 160)

    /// Black, with a bright square around a point (normalised, top-left).
    func marker(at p: NormalizedPoint) -> CIImage {
        let x = p.x * frame.width, y = (1 - p.y) * frame.height
        let dot = CIImage(color: .white).cropped(to: CGRect(x: x - 2, y: y - 2, width: 4, height: 4))
        return dot.composited(over: CIImage(color: .black).cropped(to: CGRect(origin: .zero, size: frame)))
    }

    /// Where the bright pixels are in a render, normalised, top-left.
    func centroid(_ image: CIImage) throws -> NormalizedPoint {
        let extent = image.extent.integral
        let (w, h) = (Int(extent.width), Int(extent.height))
        var pixels = [UInt8](repeating: 0, count: w * h * 4)
        Self.context.render(image, toBitmap: &pixels, rowBytes: w * 4, bounds: extent, format: .RGBA8,
                            colorSpace: CGColorSpace(name: CGColorSpace.sRGB))
        var sx = 0.0, sy = 0.0, n = 0.0
        for row in 0..<h {
            for col in 0..<w where pixels[(row * w + col) * 4] > 128 {
                sx += Double(col) + 0.5
                sy += Double(row) + 0.5   // bitmap rows are top-down
                n += 1
            }
        }
        try #require(n > 0, "marker cropped away")
        return NormalizedPoint(x: sx / n / Double(w), y: sy / n / Double(h))
    }

    func geometries() -> [(String, EditRecipe.Geometry, EditRecipe.Keystone?)] {
        var turn = EditRecipe.Geometry(); turn.quarterTurns = 1
        var flip = EditRecipe.Geometry(); flip.flipHorizontal = true; flip.quarterTurns = 3
        var tilt = EditRecipe.Geometry(); tilt.angle = 6
        var crop = EditRecipe.Geometry(); crop.angle = -4
        crop.crop = NormalizedRect(x: 0.15, y: 0.1, width: 0.6, height: 0.7)
        var keystone = EditRecipe.Keystone(); keystone.vertical = 35
        return [("turn", turn, nil), ("flip", flip, nil), ("tilt", tilt, nil), ("crop", crop, nil),
                ("keystone", EditRecipe.Geometry(), keystone), ("all", crop, keystone)]
    }

    @Test("outputPoint lands where the render puts the pixel")
    func matchesRender() throws {
        let source = NormalizedPoint(x: 0.42, y: 0.37)
        for (name, geometry, keystone) in geometries() {
            let rendered = GeometryMath.apply(geometry, keystone: keystone, to: marker(at: source))
            let seen = try centroid(rendered)
            let predicted = GeometryMath.outputPoint(source, geometry: geometry, keystone: keystone, frame: frame)
            #expect(abs(seen.x - predicted.x) < 0.02 && abs(seen.y - predicted.y) < 0.02,
                    "\(name): render \(seen), predicted \(predicted)")
        }
    }

    @Test("sourcePoint undoes outputPoint")
    func roundTrip() {
        for (name, geometry, keystone) in geometries() {
            for p in [NormalizedPoint(x: 0.3, y: 0.6), NormalizedPoint(x: 0.71, y: 0.22)] {
                let out = GeometryMath.outputPoint(p, geometry: geometry, keystone: keystone, frame: frame)
                let back = GeometryMath.sourcePoint(out, geometry: geometry, keystone: keystone, frame: frame)
                #expect(abs(back.x - p.x) < 1e-6 && abs(back.y - p.y) < 1e-6, "\(name): \(p) → \(out) → \(back)")
            }
        }
    }
}
