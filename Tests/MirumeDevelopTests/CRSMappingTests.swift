import Foundation
import MirumeCore
import MirumeMedia
import Testing
@testable import MirumeDevelop

@Suite("crs: mapping")
struct CRSMappingTests {
    func text(_ values: CRSMapping.Values, _ key: String) -> String? {
        if case .text(let t)? = values[key] { return t }
        return nil
    }

    @Test("No edit, no develop settings")
    func identity() {
        #expect(CRSMapping.values(for: EditRecipe(), isRAW: true, orientation: 1).isEmpty)
        var reset = EditRecipe()
        reset.exposure = .init()
        #expect(CRSMapping.values(for: reset, isRAW: true, orientation: 1).isEmpty)
    }

    @Test("Tone maps onto Lightroom's sliders and signs")
    func tone() {
        var r = EditRecipe()
        r.exposure = .init()
        r.exposure?.exposure = 0.5
        r.exposure?.contrast = -12
        r.highDynamicRange = .init()
        r.highDynamicRange?.highlights = 40   // ours: recover
        r.highDynamicRange?.shadows = 25
        r.whiteBalance = .init(temperature: 5200, tint: 8)
        let v = CRSMapping.values(for: r, isRAW: true, orientation: 1)
        #expect(text(v, "Exposure2012") == "+0.50")
        #expect(text(v, "Contrast2012") == "-12")
        #expect(text(v, "Highlights2012") == "-40")
        #expect(text(v, "Shadows2012") == "+25")
        #expect(text(v, "Temperature") == "5200")
        #expect(text(v, "Tint") == "+8")
        #expect(text(v, "WhiteBalance") == "Custom")
        #expect(text(v, "ProcessVersion") != nil)
        // A still has no Kelvin in Lightroom.
        #expect(text(CRSMapping.values(for: r, isRAW: false, orientation: 1), "Temperature") == nil)
    }

    @Test("Curves become 0–255 point lists")
    func curves() {
        var r = EditRecipe()
        r.curves = .init()
        r.curves?.rgb = [.init(0, 0), .init(0.5, 0.6), .init(1, 1)]
        let v = CRSMapping.values(for: r, isRAW: true, orientation: 1)
        #expect(v["ToneCurvePV2012"] == .list(["0, 0", "128, 153", "255, 255"]))
        #expect(v["ToneCurvePV2012Red"] == nil)
    }

    @Test("OKLCh hues land on the matching HSL hues", arguments: [
        (29.0, 0.0), (110.0, 60.0), (142.0, 120.0), (264.0, 240.0),
    ])
    func hue(oklch: Double, hsl: Double) {
        let got = CRSMapping.hslHue(oklchHue: oklch)
        let distance = min(abs(got - hsl), 360 - abs(got - hsl))
        #expect(distance < 20, "\(oklch) → \(got), expected about \(hsl)")
    }

    @Test("Crop is written only where Lightroom's frame is ours")
    func crop() {
        var r = EditRecipe()
        r.geometry = .init()
        r.geometry?.crop = NormalizedRect(x: 0.1, y: 0.2, width: 0.5, height: 0.6)
        #expect(text(CRSMapping.values(for: r, isRAW: true, orientation: 1), "CropRight") == "0.600000")
        #expect(CRSMapping.values(for: r, isRAW: true, orientation: 6)["HasCrop"] == nil)
        r.geometry?.quarterTurns = 1
        #expect(CRSMapping.values(for: r, isRAW: true, orientation: 1)["HasCrop"] == nil)
    }
}
