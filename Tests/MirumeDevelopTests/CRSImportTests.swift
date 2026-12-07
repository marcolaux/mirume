import Foundation
import MirumeCore
import MirumeMedia
import Testing
@testable import MirumeDevelop

@Suite("Lightroom settings import")
struct CRSImportTests {
    func roundTrip(_ recipe: EditRecipe, isRAW: Bool = true, orientation: Int? = 1) -> EditRecipe {
        let values = CRSMapping.values(for: recipe, isRAW: isRAW, orientation: orientation)
        return CRSImport.recipe(from: values, isRAW: isRAW, orientation: orientation)
    }

    func close(_ a: Double?, _ b: Double, _ tolerance: Double, _ note: String = "", line: UInt = #line) {
        guard let a else {
            Issue.record("missing value \(note)")
            return
        }
        #expect(abs(a - b) <= tolerance, "\(note) \(a) vs \(b)")
    }

    @Test("exposure, tone, clarity and dehaze come back exactly")
    func tone() {
        var recipe = EditRecipe()
        recipe.whiteBalance = .init(temperature: 5200, tint: -8)
        recipe.exposure = .init()
        recipe.exposure?.exposure = 0.75
        recipe.exposure?.contrast = 12
        recipe.exposure?.saturation = -20
        recipe.highDynamicRange = .init()
        recipe.highDynamicRange?.highlights = 35
        recipe.highDynamicRange?.shadows = 20
        recipe.highDynamicRange?.whites = -10
        recipe.highDynamicRange?.blacks = 5
        recipe.clarity = .init()
        recipe.clarity?.clarity = 30
        recipe.clarity?.structure = -15
        recipe.dehaze = .init()
        recipe.dehaze?.amount = 25

        let back = roundTrip(recipe)
        #expect(back.whiteBalance == recipe.whiteBalance)
        #expect(back.exposure == recipe.exposure)
        #expect(back.highDynamicRange == recipe.highDynamicRange)
        #expect(back.clarity == recipe.clarity)
        #expect(back.dehaze == recipe.dehaze)
    }

    @Test("white balance in Kelvin only for a RAW")
    func whiteBalanceRAWOnly() {
        var recipe = EditRecipe()
        recipe.whiteBalance = .init(temperature: 4800, tint: 5)
        recipe.exposure = .init()
        recipe.exposure?.exposure = 0.5
        let values = CRSMapping.values(for: recipe, isRAW: true, orientation: 1)
        #expect(CRSImport.recipe(from: values, isRAW: false, orientation: 1).whiteBalance == nil)
        #expect(CRSImport.recipe(from: values, isRAW: true, orientation: 1).whiteBalance?.temperature == 4800)
    }

    @Test("curves come back within a 1/255 step")
    func curves() throws {
        var recipe = EditRecipe()
        var curves = EditRecipe.Curves()
        curves.rgb = [.init(0, 0), .init(0.25, 0.2), .init(0.75, 0.82), .init(1, 1)]
        curves.blue = [.init(0, 0.05), .init(1, 0.95)]
        recipe.curves = curves
        let back = try #require(roundTrip(recipe).curves)
        #expect(back.rgb.count == 4)
        for (a, b) in zip(back.rgb, curves.rgb) {
            #expect(abs(a.x - b.x) <= 1 / 255.0 && abs(a.y - b.y) <= 1 / 255.0)
        }
        #expect(back.blue.count == 2)
        #expect(EditRecipe.Curves.isIdentity(back.red))
    }

    @Test("colour editor bands: hue within the ±100 → ±30° rounding")
    func colorEditor() throws {
        var recipe = EditRecipe()
        var editor = EditRecipe.ColorEditor()
        editor[.red] = .init(hue: 15, saturation: -30, lightness: 10)
        editor[.cyan] = .init(hue: -9, saturation: 40, lightness: -5)
        recipe.colorEditor = editor
        let back = try #require(roundTrip(recipe).colorEditor)
        for band in [EditRecipe.ColorEditor.Band.red, .cyan] {
            close(back[band].hue, editor[band].hue, 0.2, "\(band) hue")
            #expect(back[band].saturation == editor[band].saturation)
            #expect(back[band].lightness == editor[band].lightness)
        }
        #expect(back[.green].isIdentity)
    }

    @Test("colour balance hues survive the HSL detour")
    func colorBalance() throws {
        var recipe = EditRecipe()
        var balance = EditRecipe.ColorBalance()
        balance.shadows = .init(hue: 250, amount: 30, lightness: -10)
        balance.highlights = .init(hue: 60, amount: 20, lightness: 5)
        balance.midtones = .init(hue: 150, amount: 10)
        balance.master = .init(hue: 20, amount: 5, lightness: 8)
        recipe.colorBalance = balance
        let back = try #require(roundTrip(recipe).colorBalance)
        for path in [\EditRecipe.ColorBalance.shadows, \.highlights, \.midtones, \.master] {
            let a = back[keyPath: path], b = balance[keyPath: path]
            let d = abs(a.hue - b.hue)
            #expect(min(d, 360 - d) <= 2, "hue \(a.hue) vs \(b.hue)")
            #expect(a.amount == b.amount && a.lightness == b.lightness)
        }
    }

    @Test("black and white with mix and split toning")
    func blackAndWhite() throws {
        var recipe = EditRecipe()
        var mono = EditRecipe.BlackAndWhite()
        mono.isEnabled = true
        mono.red = 20
        mono.green = -15
        mono.blue = 30
        mono.highlightHue = 50
        mono.highlightSaturation = 18
        mono.shadowHue = 230
        mono.shadowSaturation = 12
        recipe.blackAndWhite = mono
        let back = try #require(roundTrip(recipe).blackAndWhite)
        #expect(back.isEnabled)
        #expect(back.red == 20 && back.green == -15 && back.blue == 30 && back.yellow == 0)
        #expect(back.highlightSaturation == 18 && back.shadowSaturation == 12)
        close(back.highlightHue, 50, 2, "highlight hue")
        close(back.shadowHue, 230, 2, "shadow hue")
    }

    @Test("detail tools: sharpening, noise, grain, fringe, vignette")
    func detail() throws {
        var recipe = EditRecipe()
        recipe.sharpening = .init()
        recipe.sharpening?.amount = 300
        recipe.sharpening?.radius = 1.5
        recipe.sharpening?.threshold = 2
        recipe.noiseReduction = .init(luminance: 40, color: 25, detail: 50)
        recipe.grain = .init()
        recipe.grain?.amount = 30
        recipe.grain?.granularity = 40
        recipe.grain?.kind = .harsh
        recipe.purpleFringe = .init()
        recipe.purpleFringe?.amount = 50
        recipe.vignette = .init()
        recipe.vignette?.amount = -30
        recipe.vignette?.midpoint = 40
        recipe.vignette?.roundness = 10
        recipe.vignette?.feather = 60

        let back = roundTrip(recipe)
        close(back.sharpening?.amount, 300, 0.1, "amount")
        close(back.sharpening?.radius, 1.5, 0.05, "radius")
        close(back.sharpening?.threshold, 2, 0.01, "threshold")
        #expect(back.noiseReduction == recipe.noiseReduction)
        #expect(back.grain == recipe.grain)
        #expect(back.purpleFringe == recipe.purpleFringe)
        #expect(back.vignette == recipe.vignette)
    }

    @Test("lens, keystone and crop with an angle")
    func optics() throws {
        var recipe = EditRecipe()
        recipe.lens = .init()
        recipe.lens?.distortion = 12
        recipe.lens?.lightFalloff = 20
        recipe.keystone = .init()
        recipe.keystone?.vertical = 15
        recipe.keystone?.horizontal = -8
        var geometry = EditRecipe.Geometry()
        geometry.angle = 2.5
        geometry.crop = NormalizedRect(x: 0.1, y: 0.05, width: 0.7, height: 0.8)
        recipe.geometry = geometry

        let back = roundTrip(recipe)
        #expect(back.lens?.distortion == 12 && back.lens?.lightFalloff == 20)
        #expect(back.keystone?.vertical == 15 && back.keystone?.horizontal == -8)
        let g = try #require(back.geometry)
        close(g.angle, 2.5, 0.01, "angle")
        let crop = try #require(g.crop)
        close(crop.x, 0.1, 1e-5); close(crop.y, 0.05, 1e-5)
        close(crop.width, 0.7, 1e-5); close(crop.height, 0.8, 1e-5)
    }

    @Test("an angle with no crop returns as an angle with no crop")
    func angleOnly() throws {
        var recipe = EditRecipe()
        var geometry = EditRecipe.Geometry()
        geometry.angle = -3
        recipe.geometry = geometry
        let g = try #require(roundTrip(recipe).geometry)
        close(g.angle, -3, 0.01)
        #expect(g.crop == nil)
    }

    @Test("a rotated file's crop is not imported")
    func rotatedFile() {
        var recipe = EditRecipe()
        var geometry = EditRecipe.Geometry()
        geometry.crop = NormalizedRect(x: 0.1, y: 0.1, width: 0.5, height: 0.5)
        recipe.geometry = geometry
        let values = CRSMapping.values(for: recipe, isRAW: true, orientation: 1)
        #expect(CRSImport.recipe(from: values, isRAW: true, orientation: 6).geometry == nil)
    }

    // MARK: Hand-written and hostile input

    static let lightroomSidecar = """
    <?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?>
    <x:xmpmeta xmlns:x="adobe:ns:meta/" x:xmptk="Adobe XMP Core 7.0-c000">
     <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
      <rdf:Description rdf:about=""
        xmlns:crs="http://ns.adobe.com/camera-raw-settings/1.0/"
        crs:Version="15.0"
        crs:ProcessVersion="15.4"
        crs:WhiteBalance="Custom"
        crs:Temperature="5350"
        crs:Tint="+11"
        crs:Exposure2012="+0.45"
        crs:Contrast2012="+18"
        crs:Highlights2012="-62"
        crs:Shadows2012="+40"
        crs:Whites2012="+7"
        crs:Blacks2012="-12"
        crs:Texture="+14"
        crs:Clarity2012="+9"
        crs:Dehaze="+6"
        crs:Saturation="-4"
        crs:SaturationAdjustmentOrange="+12"
        crs:HueAdjustmentBlue="-20"
        crs:Sharpness="40"
        crs:LuminanceSmoothing="15"
        crs:HasCrop="True"
        crs:CropTop="0.100000"
        crs:CropLeft="0.050000"
        crs:CropBottom="0.900000"
        crs:CropRight="0.950000"
        crs:CropAngle="-1.25"
        crs:HasSettings="True">
       <crs:ToneCurvePV2012>
        <rdf:Seq>
         <rdf:li>0, 0</rdf:li>
         <rdf:li>64, 58</rdf:li>
         <rdf:li>255, 255</rdf:li>
        </rdf:Seq>
       </crs:ToneCurvePV2012>
      </rdf:Description>
     </rdf:RDF>
    </x:xmpmeta>
    <?xpacket end="w"?>
    """

    @Test("a Lightroom sidecar on disk reads and imports")
    func lightroomFixture() throws {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("crs-import-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        let media = folder.appendingPathComponent("IMG_0001.dng")
        try Data().write(to: media)
        try Self.lightroomSidecar.write(to: folder.appendingPathComponent("IMG_0001.xmp"), atomically: true, encoding: .utf8)

        let values = try XMPSidecar.developSettings(for: media)
        #expect(values["Exposure2012"] == .text("+0.45"))
        let recipe = CRSImport.recipe(from: values, isRAW: true, orientation: 1)
        #expect(recipe.whiteBalance?.temperature == 5350 && recipe.whiteBalance?.tint == 11)
        close(recipe.exposure?.exposure, 0.45, 1e-9)
        #expect(recipe.exposure?.contrast == 18 && recipe.exposure?.saturation == -4)
        // Lightroom's −62 highlights recovers 62 here.
        #expect(recipe.highDynamicRange?.highlights == 62)
        #expect(recipe.highDynamicRange?.shadows == 40)
        #expect(recipe.clarity?.structure == 14 && recipe.clarity?.clarity == 9)
        close(recipe.colorEditor?[.blue].hue, -6, 1e-9, "blue hue")
        #expect(recipe.colorEditor?[.orange].saturation == 12)
        #expect(recipe.curves?.rgb.count == 3)
        close(recipe.sharpening?.amount, 40 / 0.15, 1e-6)
        #expect(recipe.noiseReduction?.luminance == 15)
        close(recipe.geometry?.angle, -1.25, 1e-9)
        close(recipe.geometry?.crop?.height, 0.8, 1e-9)
    }

    @Test("no sidecar reads as no settings")
    func noSidecar() throws {
        let media = FileManager.default.temporaryDirectory.appendingPathComponent("nothing-\(UUID().uuidString).dng")
        #expect(try XMPSidecar.developSettings(for: media).isEmpty)
    }

    @Test("garbage never crashes and never produces out-of-range values")
    func garbage() {
        let values: CRSImport.Values = [
            "Exposure2012": .text("abc"), "Contrast2012": .text(""), "Saturation": .text("nan"),
            "Highlights2012": .text("1e999"), "Shadows2012": .text("+"), "Whites2012": .text("--5"),
            "Temperature": .text("hot"), "Tint": .text("∞"),
            "Clarity2012": .text("9999"), "Dehaze": .text("-9999"),
            "ToneCurvePV2012": .list(["", "x, y", "1,2,3", "300, -40", "10, 10", "10, 20"]),
            "ToneCurvePV2012Red": .list(["5, 5"]),
            "HueAdjustmentRed": .text("1000"), "SaturationAdjustmentRed": .text("-1000"),
            "SplitToningShadowHue": .text("720.5"), "SplitToningShadowSaturation": .text("500"),
            "Sharpness": .text("900"), "SharpenRadius": .text("-4"),
            "GrainAmount": .text("1000000"), "HasCrop": .text("True"),
            "CropTop": .text("0.9"), "CropBottom": .text("0.1"), "CropLeft": .text("x"), "CropRight": .text("2"),
            "CropAngle": .text("400"), "PerspectiveVertical": .list(["wrong"]),
        ]
        let recipe = CRSImport.recipe(from: values, isRAW: true, orientation: nil)
        #expect(recipe.exposure == nil)
        #expect((recipe.clarity?.clarity ?? 0) <= 100)
        #expect((recipe.dehaze?.amount ?? 0) >= -100)
        #expect(abs(recipe.geometry?.angle ?? 0) <= 45)
        #expect(recipe.geometry?.crop == nil)
        for point in recipe.curves?.rgb ?? [] {
            #expect((0...1).contains(point.x) && (0...1).contains(point.y))
        }
        #expect((recipe.sharpening?.amount ?? 0) <= 1000)
        #expect((recipe.sharpening?.radius ?? 1) >= EditRecipe.Sharpening.radiusRange.lowerBound)
        #expect((recipe.grain?.amount ?? 0) <= 100)
        // And the whole thing encodes: a stored recipe must stay valid JSON.
        #expect((try? JSONEncoder().encode(recipe)) != nil)
    }
}
