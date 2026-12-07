import CoreImage
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

@Suite("Monochrome toolset")
struct MonochromeTests {
    let helper = DetailOpticsTests()

    /// Three flat bands (shadow, midtone, highlight in display terms), each
    /// carrying the same fine texture in stops, so a structure slider's reach
    /// can be read per band.
    func bands(_ w: Int = 300, _ h: Int = 240) -> CIImage {
        helper.make(w, h) { x, y in
            let level: Float = y < h / 3 ? 0.012 : y < 2 * h / 3 ? 0.2 : 0.85
            let texture: Float = ((x / 2 + y / 2) % 2 == 0) ? 1.08 : 0.92
            let v = level * texture
            return SIMD3(v, v, v)
        }
    }

    /// Texture contrast of one band: the variance of log luminance in its middle.
    func texture(_ p: DetailOpticsTests.Pixels, band: Int) -> Float {
        let h = p.height / 3
        return helper.variance(p, x: 40..<(p.width - 40), y: (band * h + 20)..<((band + 1) * h - 20)) { p, x, y in
            log2(max(p.luma(x, y), 1e-6))
        }
    }

    // What each tonal range reaches, and every number measured against
    // Silver Efex, is in `StructureTests`.

    @Test("Negative structure softens texture; mean brightness of a band holds")
    func structureSoftens() {
        let image = bands()
        let plain = helper.render(image) { _ in }
        let out = helper.render(image) { $0.monochrome = .init(); $0.monochrome?.structureMidtones = -100 }
        #expect(texture(out, band: 1) < texture(plain, band: 1) * 0.3)
        let mid = 120
        var a: Float = 0, b: Float = 0
        for x in 40..<260 { for y in (mid - 20)..<(mid + 20) { a += plain.luma(x, y); b += out.luma(x, y) } }
        #expect(abs(a / b - 1) < 0.02)
    }

    @Test("A big step gets less gain than texture: no halo beyond a few percent")
    func structureEdge() {
        // A 3-stop edge; next to it the flat sides must stay nearly flat.
        let image = helper.make(200, 100) { x, _ in
            let v: Float = x < 100 ? 0.05 : 0.4
            return SIMD3(v, v, v)
        }
        let out = helper.render(image) { $0.monochrome = .init(); $0.monochrome?.structureMidtones = 100
            $0.monochrome?.structureShadows = 100 }
        func display(_ v: Float) -> Float { v <= 0.0031308 ? v * 12.92 : 1.055 * pow(v, 1 / 2.4) - 0.055 }
        var worst: Float = 0
        for x in 60..<140 {
            let expected: Float = x < 100 ? 0.05 : 0.4
            worst = max(worst, abs(display(out.luma(x, 50)) - display(expected)))
        }
        // A 3-stop edge is an edge, not texture: the bases do not cross it.
        #expect(worst < 0.082, "overshoot \(worst) of the display scale")
        // And far from the edge nothing moved.
        #expect(abs(out.luma(20, 50) - 0.05) < 0.001)
        #expect(abs(out.luma(180, 50) - 0.4) < 0.004)
    }

    @Test("Toning keeps lightness, tints the darks with the silver and the lights with the paper")
    func toningShape() {
        let ramp = helper.make(256, 8) { x, _ in
            let v = pow(Float(x) / 255, 2.2)
            return SIMD3(v, v, v)
        }
        let plain = helper.render(ramp) { _ in }
        // A red-brown silver (hue ~30°: R up, B down) and a blue paper (hue ~250°).
        let out = helper.render(ramp) {
            $0.monochrome = .init()
            $0.monochrome?.toning = .init(silverHue: 40, silverStrength: 100, paperHue: 250, paperStrength: 100)
        }
        // Up to the lightest tones, where a tinted paper is allowed to be
        // darker than a white one (checked below).
        for x in stride(from: 8, to: 200, by: 16) {
            let before = plain.luma(x, 4), after = out.luma(x, 4)
            #expect(abs(after - before) < 0.035 * max(before, 0.02) + 0.002, "luminance moved at \(x): \(before) → \(after)")
        }
        let dark = out[70, 4], light = out[235, 4]
        #expect(dark.x > dark.z * 1.15, "silver is warm in the darks: \(dark)")
        #expect(light.z > light.x * 1.03, "paper is blue in the lights: \(light)")
        // Paper white is tinted and still within display white.
        let white = out[255, 4]
        #expect(max(white.x, white.y, white.z) <= 1.0005 && white.z > white.x)
        // Black stays black and neutral.
        let black = out[0, 4]
        #expect(max(abs(black.x), abs(black.y), abs(black.z)) < 0.001)
    }

    @Test("A toned colour picture is a monochrome one")
    func toningReplacesColour() {
        let image = helper.make(64, 8) { x, _ in x < 32 ? SIMD3(0.5, 0.1, 0.1) : SIMD3(0.1, 0.1, 0.5) }
        let out = helper.render(image) {
            $0.monochrome = .init()
            $0.monochrome?.toning = EditRecipe.Toning.Preset.sepia.toning
        }
        let a = out[10, 4], b = out[50, 4]
        // Both halves end on the same hue: red over blue in each.
        #expect(a.x > a.z && b.x > b.z)
    }

    @Test("Hues without strength, and zero structure, are no edit at all")
    func identity() {
        var recipe = EditRecipe()
        recipe.monochrome = .init()
        recipe.monochrome?.toning.silverHue = 200
        recipe.monochrome?.toning.balance = 40
        #expect(recipe.isIdentity)
        #expect(recipe.contentHash == EditRecipe().contentHash)
        recipe.monochrome?.toning.paperStrength = 10
        #expect(!recipe.isIdentity)
        #expect(recipe.tools == [.monochrome])
    }

    @Test("The group survives the stored form, and an older recipe decodes without it")
    func coding() throws {
        var recipe = EditRecipe()
        recipe.monochrome = .init()
        recipe.monochrome?.structureShadows = 35
        recipe.monochrome?.toning = EditRecipe.Toning.Preset.selenium.toning
        let back = try EditRecipe.decode(recipe.encoded())
        #expect(back == recipe.normalized)
        let old = try EditRecipe.decode(Data(#"{"schema":1,"monochrome":{"structureMidtones":12}}"#.utf8))
        #expect(old.monochrome?.structureMidtones == 12)
        #expect(old.monochrome?.toning == EditRecipe.Toning())
        #expect(try EditRecipe.decode(Data(#"{"schema":1}"#.utf8)).monochrome == nil)
    }

    @Test("A look LUT carries the toning and names the structure it leaves out")
    func bakeable() {
        var recipe = EditRecipe()
        recipe.monochrome = .init()
        recipe.monochrome?.structureMidtones = 50
        recipe.monochrome?.toning = EditRecipe.Toning.Preset.sepia.toning
        let (reduced, excluded) = ExportLUT.bakeableRecipe(recipe)
        #expect(excluded == ["monochrome"])
        #expect(reduced.monochrome?.hasStructure == false)
        #expect(reduced.monochrome?.toning == EditRecipe.Toning.Preset.sepia.toning)
        recipe.monochrome?.structureMidtones = 0
        #expect(ExportLUT.bakeableRecipe(recipe).excluded.isEmpty)
    }

    // MARK: Sensor detection

    /// A TIFF with IFD0 (an RGB thumbnail, as cameras write) and one SubIFD.
    static func dng(photometric: UInt16, samples: UInt16, cfa: Bool, bigEndian: Bool = false) -> Data {
        func u16(_ v: UInt16) -> Data { withUnsafeBytes(of: bigEndian ? v.bigEndian : v.littleEndian) { Data($0) } }
        func u32(_ v: UInt32) -> Data { withUnsafeBytes(of: bigEndian ? v.bigEndian : v.littleEndian) { Data($0) } }
        func short(_ tag: UInt16, _ v: UInt16) -> Data { u16(tag) + u16(3) + u32(1) + u16(v) + u16(0) }
        func long(_ tag: UInt16, _ v: UInt32) -> Data { u16(tag) + u16(4) + u32(1) + u32(v) }
        var out = Data(bigEndian ? [0x4D, 0x4D] : [0x49, 0x49]) + u16(42) + u32(8)
        let ifd0Entries = 4
        let subOffset = UInt32(8 + 2 + ifd0Entries * 12 + 4)
        out += u16(UInt16(ifd0Entries))
        out += long(254, 1) + short(262, 2) + short(277, 3) + long(330, subOffset)
        out += u32(0)
        var sub = [long(254, 0), short(262, photometric), short(277, samples)]
        if cfa { sub.append(short(33421, 2)) }
        out += u16(UInt16(sub.count)) + sub.reduce(Data(), +) + u32(0)
        return out
    }

    @Test("A LinearRaw image with one sample and no CFA is a monochrome sensor; nothing else is")
    func detection() {
        #expect(MonochromeSensor.isMonochrome(dng: Self.dng(photometric: 34892, samples: 1, cfa: false)))
        #expect(MonochromeSensor.isMonochrome(dng: Self.dng(photometric: 34892, samples: 1, cfa: false, bigEndian: true)))
        // Bayer.
        #expect(!MonochromeSensor.isMonochrome(dng: Self.dng(photometric: 32803, samples: 1, cfa: true)))
        // A demosaiced linear DNG (three samples).
        #expect(!MonochromeSensor.isMonochrome(dng: Self.dng(photometric: 34892, samples: 3, cfa: false)))
        // Not a TIFF, truncated, empty.
        #expect(!MonochromeSensor.isMonochrome(dng: Data("FUJIFILMCCD-RAW".utf8)))
        #expect(!MonochromeSensor.isMonochrome(dng: Self.dng(photometric: 34892, samples: 1, cfa: false).prefix(30)))
        #expect(!MonochromeSensor.isMonochrome(dng: Data()))
        // The Bayer test fixture, and the source built on it.
        #expect(!MonochromeSensor.isMonochrome(dng: SyntheticDNG.make(width: 64, height: 48)))
    }
}
