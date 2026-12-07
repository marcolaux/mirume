import CoreImage
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

@Suite("Brush raster")
struct BrushRasterTests {
    static let context = CIContext(options: [.cacheIntermediates: false])

    /// The mask's value at a normalised, top-left point of the frame.
    func value(_ mask: CIImage, at p: NormalizedPoint, frame: CGSize) -> Float {
        var out = [Float](repeating: 0, count: 4)
        let x = (p.x * frame.width).rounded(.down), y = ((1 - p.y) * frame.height).rounded(.down)
        Self.context.render(mask, toBitmap: &out, rowBytes: 16, bounds: CGRect(x: x, y: y, width: 1, height: 1),
                            format: .RGBAf, colorSpace: nil)
        return out[0]
    }

    let frame = CGSize(width: 6000, height: 4000)

    @Test("A stroke near the top left lands at the top left, not mirrored")
    func orientation() {
        let strokes = EditRecipe.BrushStrokes(strokes: [
            .init(points: [.init(x: 0.1, y: 0.1), .init(x: 0.3, y: 0.1)], radius: 0.03, hardness: 80),
        ])
        let mask = BrushRaster.mask(strokes, frame: frame)
        #expect(abs(mask.extent.width - 6000) < 1 && abs(mask.extent.height - 4000) < 1)
        #expect(value(mask, at: .init(x: 0.2, y: 0.1), frame: frame) > 0.95)
        #expect(value(mask, at: .init(x: 0.2, y: 0.9), frame: frame) < 0.01)
        #expect(value(mask, at: .init(x: 0.6, y: 0.1), frame: frame) < 0.01)
    }

    @Test("Soft edges, and the eraser takes paint away")
    func softAndErase() {
        let paint = EditRecipe.BrushStrokes.Stroke(points: [.init(x: 0.5, y: 0.5)], radius: 0.05, hardness: 0)
        let soft = BrushRaster.mask(.init(strokes: [paint]), frame: frame)
        let centre = value(soft, at: .init(x: 0.5, y: 0.5), frame: frame)
        let edge = value(soft, at: .init(x: 0.5 + 0.035 * 6000 / 6000, y: 0.5), frame: frame)
        #expect(centre > 0.9 && edge > 0.02 && edge < 0.6, "centre \(centre), edge \(edge)")

        var erase = paint
        erase.isEraser = true
        erase.hardness = 100
        let erased = BrushRaster.mask(.init(strokes: [paint, erase]), frame: frame)
        #expect(value(erased, at: .init(x: 0.5, y: 0.5), frame: frame) < 0.05)
    }

    @Test("Dabs are evenly spaced along the path")
    func spacing() {
        let dabs = BrushRaster.dabs([(0, 0), (10, 0), (10, 10)], spacing: 2.5)
        #expect(dabs.count == 9)
        #expect(dabs.last.map { abs($0.x - 10) < 1e-9 && abs($0.y - 10) < 1e-9 } == true)
    }

    @Test("Pressure is interpolated between points and sets the spacing")
    func pressureDabs() {
        let points = [BrushRaster.Dab(x: 0, y: 0, pressure: 0), BrushRaster.Dab(x: 10, y: 0, pressure: 1)]
        let dabs = BrushRaster.dabs(points, spacing: { 1 + $0 })
        // Pressure rises with x, and every dab's gap is the spacing at the one before it.
        for (a, b) in zip(dabs, dabs.dropFirst()) {
            #expect(abs(b.x - a.x - (1 + a.pressure)) < 1e-9)
            #expect(abs(b.pressure - b.x / 10) < 1e-9)
        }
        #expect(dabs.count > 3)
    }

    @Test("A light touch paints a smaller, fainter dab; a mouse stroke is unchanged")
    func pressure() {
        let heavy = EditRecipe.BrushStrokes.Stroke(points: [.init(x: 0.5, y: 0.5)], radius: 0.05, hardness: 100,
                                                   pressures: [1])
        let light = EditRecipe.BrushStrokes.Stroke(points: [.init(x: 0.5, y: 0.5)], radius: 0.05, hardness: 100,
                                                   pressures: [0.1])
        let plain = EditRecipe.BrushStrokes.Stroke(points: [.init(x: 0.5, y: 0.5)], radius: 0.05, hardness: 100)
        let heavyMask = BrushRaster.mask(.init(strokes: [heavy]), frame: frame)
        let lightMask = BrushRaster.mask(.init(strokes: [light]), frame: frame)
        let plainMask = BrushRaster.mask(.init(strokes: [plain]), frame: frame)
        // Radius 0.05 × 6000 = 300 px; at pressure 0.1 the size share is 0.28 → 84 px.
        let inside = NormalizedPoint(x: 0.5 + 60.0 / 6000, y: 0.5), ring = NormalizedPoint(x: 0.5 + 200.0 / 6000, y: 0.5)
        #expect(value(heavyMask, at: ring, frame: frame) > 0.95)
        #expect(value(plainMask, at: ring, frame: frame) > 0.95)
        #expect(value(lightMask, at: ring, frame: frame) < 0.01)
        let faint = value(lightMask, at: inside, frame: frame)
        #expect(faint > 0.05 && faint < 0.3, "flow share at 0.1 pressure is 0.145, got \(faint)")

        // Size off: the light dab is full size, still faint.
        var sizeOff = light
        sizeOff.pressureSizes = false
        let sizeOffMask = BrushRaster.mask(.init(strokes: [sizeOff]), frame: frame)
        let edge = value(sizeOffMask, at: ring, frame: frame)
        #expect(edge > 0.05 && edge < 0.3, "got \(edge)")
    }

    @Test("Pressure survives the recipe's JSON, and old strokes still read")
    func codable() throws {
        let stroke = EditRecipe.BrushStrokes.Stroke(points: [.init(x: 0.1, y: 0.2), .init(x: 0.3, y: 0.4)], radius: 0.02,
                                                    pressures: [0.3, 0.9], pressureSizes: false)
        let data = try JSONEncoder().encode(EditRecipe.BrushStrokes(strokes: [stroke]))
        let back = try JSONDecoder().decode(EditRecipe.BrushStrokes.self, from: data)
        #expect(back.strokes == [stroke])

        let old = Data(#"{"strokes":[{"points":[{"x":0.1,"y":0.2}],"radius":0.02,"hardness":80,"flow":100,"isEraser":false}]}"#.utf8)
        let decoded = try JSONDecoder().decode(EditRecipe.BrushStrokes.self, from: old)
        #expect(decoded.strokes.first?.pressures == nil)
        #expect(decoded.strokes.first?.radius(at: 0) == 0.02)
        #expect(decoded.strokes.first?.hardness == 80)

        // A mouse stroke's JSON carries no pressure keys.
        let plain = try JSONEncoder().encode(EditRecipe.BrushStrokes.Stroke(points: [.init(x: 0, y: 0)], radius: 0.01))
        #expect(!String(decoding: plain, as: UTF8.self).contains("pressure"))
    }
}
