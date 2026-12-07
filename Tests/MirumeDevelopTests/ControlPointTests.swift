import CoreImage
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

/// Control points: a radial gradient with the bell falloff and tone and
/// colour selectivity, against Silver Efex's measured weights
/// (`research_notes/Silver Efex hands-on/measurements.md`, "Selective
/// adjustments").
@Suite("Control point masks")
struct ControlPointTests {
    let helper = DetailOpticsTests()
    static let size = 800

    /// Eleven greys and five colours in vertical bands, as display levels.
    static let greys: [Double] = [26, 51, 76, 102, 115, 128, 140, 153, 178, 204, 230]
    static let colours: [SIMD3<Double>] = [
        SIMD3(200, 60, 46), SIMD3(60, 170, 70), SIMD3(70, 90, 220), SIMD3(210, 200, 90), SIMD3(170, 120, 115),
    ]
    static let bands = 16

    static func linear(_ c: SIMD3<Double>) -> SIMD3<Float> {
        SIMD3(StructureTests.linear(c.x), StructureTests.linear(c.y), StructureTests.linear(c.z))
    }

    /// Bands across the width; rows 0..<80 are a grey 128 pad for the point to sit on.
    var mosaic: CIImage {
        helper.make(Self.size, Self.size) { x, y in
            if y < 80 { return Self.linear(SIMD3(repeating: 128)) }
            let band = min(x * Self.bands / Self.size, Self.bands - 1)
            return band < 11 ? Self.linear(SIMD3(repeating: Self.greys[band])) : Self.linear(Self.colours[band - 11])
        }
    }

    func mask(_ shape: EditRecipe.MaskShape, on picture: CIImage) -> DetailOpticsTests.Pixels {
        let source = DevelopSource(stillImage: picture)
        return helper.read(MaskBuilder.image(.init(components: [.init(shape)]), source: source, lens: nil, scale: 1,
                                             picture: picture, original: picture))
    }

    func value(_ p: DetailOpticsTests.Pixels, _ x: Int, _ y: Int) -> Double { Double(p[x, y].x) }

    @Test("The bell follows the ten measured rings")
    func bell() {
        let flat = helper.make(Self.size, Self.size) { _, _ in SIMD3(0.2, 0.2, 0.2) }
        let r = 0.1 * Double(Self.size)
        let p = mask(.radial(.init(center: .init(x: 0.5, y: 0.5), radiusX: 0.1, radiusY: 0.1, feather: 100, falloff: .bell)), on: flat)
        // Ring averages, distance in radii: theirs.
        let rings: [(ClosedRange<Double>, Double)] = [
            (0...0.25, 0.99), (0.25...0.5, 0.95), (0.5...0.75, 0.83), (0.75...1, 0.65), (1...1.25, 0.48),
            (1.25...1.5, 0.34), (1.5...2, 0.20), (2...2.5, 0.10), (2.5...3, 0.06), (3...4, 0.03),
        ]
        for (ring, theirs) in rings {
            var sum = 0.0, count = 0.0
            for step in 0..<40 {
                let u = ring.lowerBound + (ring.upperBound - ring.lowerBound) * (Double(step) + 0.5) / 40
                // Weighted by the ring's circumference, as a tile average is.
                sum += value(p, 400 + Int(u * r), 400) * u; count += u
            }
            #expect(abs(sum / count - theirs) < 0.03, "ring \(ring): \(sum / count) against \(theirs)")
        }
        // The same along the other axis and the diagonal: a circle.
        #expect(abs(value(p, 400, 400 + Int(r)) - value(p, 400 + Int(r), 400)) < 0.01)
        #expect(abs(value(p, 400 + Int(r * 0.7071), 400 + Int(r * 0.7071)) - value(p, 400 + Int(r), 400)) < 0.02)
    }

    @Test("Feather 0 is a hard disc at the radius; the shape is the same at every radius")
    func featherAndRadius() {
        let flat = helper.make(Self.size, Self.size) { _, _ in SIMD3(0.2, 0.2, 0.2) }
        let hard = mask(.radial(.init(center: .init(x: 0.5, y: 0.5), radiusX: 0.1, radiusY: 0.1, feather: 0, falloff: .bell)), on: flat)
        #expect(value(hard, 400 + 60, 400) > 0.99)
        #expect(value(hard, 400 + 72, 400) > 0.9)
        #expect(value(hard, 400 + 92, 400) < 0.1)
        #expect(value(hard, 400 + 110, 400) < 0.01)
        for radius in [0.05, 0.2] {
            let p = mask(.radial(.init(center: .init(x: 0.5, y: 0.5), radiusX: radius, radiusY: radius, feather: 100, falloff: .bell)), on: flat)
            let r = radius * Double(Self.size)
            #expect(abs(value(p, 400 + Int(r), 400) - 0.55) < 0.03, "radius \(radius) at 1 r")
            #expect(abs(value(p, 400 + Int(1.1 * r), 400) - 0.48) < 0.03, "radius \(radius) at 1.1 r")
            #expect(abs(value(p, 400 + Int(1.75 * r), 400) - 0.19) < 0.03, "radius \(radius) at 1.75 r")
        }
        // An ellipse, turned: the long axis reaches further.
        let ellipse = mask(.radial(.init(center: .init(x: 0.5, y: 0.5), radiusX: 0.2, radiusY: 0.05, angle: 90, feather: 100, falloff: .bell)), on: flat)
        #expect(value(ellipse, 400, 400 + 160) > 0.5)
        #expect(value(ellipse, 400 + 160, 400) < 0.05)
    }

    /// The point on the grey pad; weights read in the bands, divided by the
    /// bell at that place (a wide bell, so the division is by nearly 1).
    func selectivity(tone: Double, color: Double, at point: NormalizedPoint = .init(x: 0.5, y: 0.05)) -> [Double] {
        let wide = EditRecipe.RadialGradient(center: point, radiusX: 3, radiusY: 3, feather: 100, falloff: .bell,
                                             tone: tone, color: color)
        let plain = EditRecipe.RadialGradient(center: point, radiusX: 3, radiusY: 3, feather: 100, falloff: .bell)
        let selected = mask(.radial(wide), on: mosaic), all = mask(.radial(plain), on: mosaic)
        return (0..<Self.bands).map { band in
            let x = band * Self.size / Self.bands + Self.size / Self.bands / 2
            return value(selected, x, 400) / value(all, x, 400)
        }
    }

    @Test("Tone selectivity follows the measured rows")
    func tone() {
        // Greys 26 … 230 with the point on 128.
        let broad = selectivity(tone: 50, color: 0)
        let theirsBroad = [0.32, 0.50, 0.70, 0.87, 0.95, 1.01, 0.96, 0.91, 0.78, 0.64, 0.53]
        for i in 0..<11 { #expect(abs(broad[i] - theirsBroad[i]) < 0.12, "tone 50, grey \(Self.greys[i]): \(broad[i]) against \(theirsBroad[i])") }
        let narrow = selectivity(tone: 100, color: 0)
        let theirsNarrow = [0.00, 0.01, 0.03, 0.15, 0.44, 1.00, 0.50, 0.19, 0.04, 0.02, 0.01]
        for i in 0..<11 { #expect(abs(narrow[i] - theirsNarrow[i]) < 0.07, "tone 100, grey \(Self.greys[i]): \(narrow[i]) against \(theirsNarrow[i])") }
        // A colour is compared by the mean of its channels: blue 70/90/220 is 127.
        #expect(narrow[13] > 0.9)
        // Off is off.
        for weight in selectivity(tone: 0, color: 0) { #expect(abs(weight - 1) < 0.005) }
    }

    @Test("The reference is what lies under the point")
    func reference() {
        // On the grey 51 band: the dark tones are selected (theirs 0.97 at 51, 0.26 at 230).
        let x = (1.0 + 0.5) / Double(Self.bands)
        let dark = selectivity(tone: 50, color: 0, at: .init(x: x, y: 0.5))
        #expect(dark[1] > 0.97)
        #expect(abs(dark[10] - 0.26) < 0.08)
        #expect(abs(dark[5] - 0.60) < 0.1)
    }

    @Test("Colour selectivity tells colour from grey, whatever the brightness")
    func colour() {
        // Point on grey, colour 100: every grey stays, every colour goes, the pale rose too.
        let grey = selectivity(tone: 0, color: 100)
        for i in 0..<11 { #expect(grey[i] > 0.93, "grey \(Self.greys[i]): \(grey[i])") }
        for i in 11..<16 { #expect(grey[i] < 0.02, "colour \(i - 11): \(grey[i])") }
        // At 50: saturated colours keep a little, the pale one about half (theirs 0.10 to 0.32, rose 0.52).
        let half = selectivity(tone: 0, color: 50)
        for i in 11..<15 { #expect(half[i] < 0.45, "colour \(i - 11) at 50: \(half[i])") }
        #expect(half[15] > 0.4 && half[15] < 0.95)
        // Point on red, default 50/50: red stays, the rest falls away (theirs 0.97; greys ≤ 0.10, others ≤ 0.19).
        let x = (11.0 + 0.5) / Double(Self.bands)
        let red = selectivity(tone: 50, color: 50, at: .init(x: x, y: 0.5))
        #expect(red[11] > 0.95)
        for i in 0..<11 { #expect(red[i] < 0.25, "grey \(Self.greys[i]) from red: \(red[i])") }
        for i in 12..<15 { #expect(red[i] < 0.25, "colour \(i - 11) from red: \(red[i])") }
    }

    @Test("A linear gradient with selectivity is a control line")
    func line() {
        // Full on the left, none on the right; the reference is under the start, on grey 128.
        let start = NormalizedPoint(x: (5.0 + 0.5) / Double(Self.bands), y: 0.5)
        let plain = mask(.linear(.init(start: start, end: .init(x: 1.2, y: 0.5))), on: mosaic)
        let selective = mask(.linear(.init(start: start, end: .init(x: 1.2, y: 0.5), tone: 100)), on: mosaic)
        func band(_ p: DetailOpticsTests.Pixels, _ i: Int) -> Double { value(p, i * Self.size / Self.bands + 25, 400) }
        #expect(band(plain, 0) > 0.99 && band(selective, 5) > 0.97)
        #expect(band(selective, 0) < 0.02)
        #expect(band(selective, 3) / band(plain, 3) < 0.25)
        // Unselective, it is the plain ramp it always was.
        let same = mask(.linear(.init(start: start, end: .init(x: 1.2, y: 0.5), tone: 0, color: 0)), on: mosaic)
        for i in 0..<Self.bands { #expect(abs(band(same, i) - band(plain, i)) < 0.001) }
    }

    @Test("A colour is still found after the picture has been turned black and white")
    func survivesBlackAndWhite() {
        let source = DevelopSource(stillImage: mosaic)
        var recipe = EditRecipe()
        recipe.blackAndWhite = .init()
        recipe.blackAndWhite?.isEnabled = true
        let plain = helper.read(helper.engine.render(source, recipe: recipe, scale: 1).image)
        var adjustments = EditRecipe()
        adjustments.exposure = .init(); adjustments.exposure?.exposure = 1
        let x = (11.0 + 0.5) / Double(Self.bands)
        let point = EditRecipe.RadialGradient(center: .init(x: x, y: 0.5), radiusX: 3, radiusY: 3, feather: 100,
                                              falloff: .bell, tone: 0, color: 100)
        recipe.layers = [.init(name: "Red", mask: .init(components: [.init(.radial(point))]), adjustments: adjustments)]
        let lit = helper.read(helper.engine.render(source, recipe: recipe, scale: 1).image)
        func gain(_ band: Int) -> Double {
            let px = band * Self.size / Self.bands + 25
            return Double(lit.luma(px, 400)) / Double(plain.luma(px, 400))
        }
        // The red band is a stop brighter; the grey that red turns into is not.
        #expect(gain(11) > 1.8)
        for band in 0..<11 { #expect(gain(band) < 1.05, "grey band \(band) moved: ×\(gain(band))") }
        #expect(gain(13) < 1.05)
    }

    @Test("The same selection at half size")
    func scaleFree() {
        let source = DevelopSource(stillImage: mosaic)
        let point = EditRecipe.RadialGradient(center: .init(x: 0.5, y: 0.05), radiusX: 0.3, radiusY: 0.3, feather: 100,
                                              falloff: .bell, tone: 70, color: 30)
        let layer = EditRecipe.Layer(name: "P", mask: .init(components: [.init(.radial(point))]), adjustments: .init())
        let full = helper.read(helper.engine.maskImage(for: layer, source: source, recipe: .init(), scale: 1).image)
        let half = helper.read(helper.engine.maskImage(for: layer, source: source, recipe: .init(), scale: 0.5).image)
        #expect(half.width == full.width / 2)
        for band in 0..<Self.bands {
            let x = band * Self.size / Self.bands + 25
            for y in [200, 400, 700] {
                #expect(abs(value(full, x, y) - value(half, x / 2, y / 2)) < 0.02, "band \(band), row \(y)")
            }
        }
    }

    @Test("Recipes from before these fields read as plain gradients")
    func decoding() throws {
        let radial = try JSONDecoder().decode(EditRecipe.RadialGradient.self, from: Data(
            #"{"center":{"x":0.5,"y":0.5},"radiusX":0.2,"radiusY":0.1,"angle":10,"feather":40}"#.utf8))
        #expect(radial.falloff == .plain && radial.tone == 0 && radial.color == 0 && radial.feather == 40)
        let linear = try JSONDecoder().decode(EditRecipe.LinearGradient.self, from: Data(
            #"{"start":{"x":0.5,"y":0.2},"end":{"x":0.5,"y":0.8}}"#.utf8))
        #expect(!linear.isSelective)
        let point = EditRecipe.RadialGradient(center: .init(x: 0.3, y: 0.4), radiusX: 0.1, radiusY: 0.1, feather: 100,
                                              falloff: .bell, tone: 50, color: 20)
        #expect(try JSONDecoder().decode(EditRecipe.RadialGradient.self, from: JSONEncoder().encode(point)) == point)
        #expect(EditRecipe.MaskShape.radial(point).isControlPoint && EditRecipe.MaskShape.radial(point).readsPicture)
        #expect(!EditRecipe.MaskShape.radial(radial).readsPicture)
        #expect(LayersOutline.kindKey(.radial(point)) == "controlPoint" && LayersOutline.kindKey(.radial(radial)) == "radial")
    }
}
