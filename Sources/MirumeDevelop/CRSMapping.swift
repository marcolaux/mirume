import Foundation
import MirumeCore
import MirumeMedia

/// A recipe as Lightroom / Camera Raw develop settings (`crs:`), for the
/// opt-in sidecar.
///
/// **Approximate by nature** (docs/DEVELOP.md, §crs): the two engines differ,
/// so this carries intent, not pixels. Where Lightroom has a matching tool
/// the value is scaled onto its range; where it has none (levels, the luma
/// curve, brightness, manual chromatic aberration) nothing is written rather
/// than something wrong. Geometry is written only where the frames agree:
/// no quarter turns or flips, and a file whose EXIF orientation is upright,
/// since Lightroom's crop is in the camera's unrotated frame.
public enum CRSMapping {
    public typealias Values = [String: XMPSidecar.Value]

    /// - Parameters:
    ///   - isRAW: white balance in Kelvin is a RAW property in Lightroom.
    ///   - orientation: the file's EXIF orientation (1–8), nil for unknown.
    public static func values(for recipe: EditRecipe, isRAW: Bool, orientation: Int?) -> Values {
        let recipe = recipe.normalized
        guard !recipe.isIdentity else { return [:] }
        var v: Values = [
            "Version": .text("15.0"),
            "ProcessVersion": .text("11.0"),
            "HasSettings": .text("True"),
        ]

        if isRAW, let wb = recipe.whiteBalance, let temperature = wb.temperature {
            v["WhiteBalance"] = .text("Custom")
            v["Temperature"] = int(temperature)
            v["Tint"] = signed(wb.tint ?? 0)
        }
        if let exposure = recipe.exposure {
            if exposure.exposure != 0 { v["Exposure2012"] = .text(String(format: "%+.2f", exposure.exposure)) }
            if exposure.contrast != 0 { v["Contrast2012"] = signed(exposure.contrast) }
            if exposure.saturation != 0 { v["Saturation"] = signed(exposure.saturation) }
        }
        if let hdr = recipe.highDynamicRange {
            // Ours: positive highlights recover (darken); Lightroom's: negative does.
            if hdr.highlights != 0 { v["Highlights2012"] = signed(-hdr.highlights) }
            if hdr.shadows != 0 { v["Shadows2012"] = signed(hdr.shadows) }
            if hdr.whites != 0 { v["Whites2012"] = signed(hdr.whites) }
            if hdr.blacks != 0 { v["Blacks2012"] = signed(hdr.blacks) }
        }
        if let clarity = recipe.clarity {
            if clarity.clarity != 0 { v["Clarity2012"] = signed(clarity.clarity) }
            if clarity.structure != 0 { v["Texture"] = signed(clarity.structure) }
        }
        if let dehaze = recipe.dehaze, dehaze.amount != 0 { v["Dehaze"] = signed(dehaze.amount) }
        curves(recipe.curves, into: &v)
        colorEditor(recipe.colorEditor, into: &v)
        colorBalance(recipe.colorBalance, into: &v)
        blackAndWhite(recipe.blackAndWhite, hasBalance: recipe.colorBalance != nil, into: &v)
        detail(recipe, into: &v)
        optics(recipe, orientation: orientation, into: &v)
        return v
    }

    // MARK: - Groups

    static func curves(_ curves: EditRecipe.Curves?, into v: inout Values) {
        guard let curves else { return }
        func points(_ list: [EditRecipe.Curves.Point]) -> XMPSidecar.Value {
            .list(list.map { "\(Int(($0.x * 255).rounded())), \(Int(($0.y * 255).rounded()))" })
        }
        var any = false
        for (key, list) in [("ToneCurvePV2012", curves.rgb), ("ToneCurvePV2012Red", curves.red),
                            ("ToneCurvePV2012Green", curves.green), ("ToneCurvePV2012Blue", curves.blue)]
            where !EditRecipe.Curves.isIdentity(list) {
            v[key] = points(list)
            any = true
        }
        if any { v["ToneCurveName2012"] = .text("Custom") }
    }

    /// Lightroom's eight HSL bands are ours, one to one (cyan is its aqua).
    static let bandNames: [(EditRecipe.ColorEditor.Band, String)] = [
        (.red, "Red"), (.orange, "Orange"), (.yellow, "Yellow"), (.green, "Green"),
        (.cyan, "Aqua"), (.blue, "Blue"), (.purple, "Purple"), (.magenta, "Magenta"),
    ]

    static func colorEditor(_ editor: EditRecipe.ColorEditor?, into v: inout Values) {
        guard let editor else { return }
        for (band, name) in bandNames {
            let adjustment = editor[band]
            guard !adjustment.isIdentity else { continue }
            // Our hue shift is ±30°; Lightroom's slider is ±100.
            v["HueAdjustment\(name)"] = signed(adjustment.hue / 30 * 100)
            v["SaturationAdjustment\(name)"] = signed(adjustment.saturation)
            v["LuminanceAdjustment\(name)"] = signed(adjustment.lightness)
        }
    }

    static func colorBalance(_ balance: EditRecipe.ColorBalance?, into v: inout Values) {
        guard let balance, !balance.isIdentity else { return }
        // Lightroom 10's colour grading keeps its shadow and highlight wheels
        // under the split-toning names.
        let zones: [(EditRecipe.ColorBalance.Zone, hue: String, sat: String, lum: String)] = [
            (balance.shadows, "SplitToningShadowHue", "SplitToningShadowSaturation", "ColorGradeShadowLum"),
            (balance.highlights, "SplitToningHighlightHue", "SplitToningHighlightSaturation", "ColorGradeHighlightLum"),
            (balance.midtones, "ColorGradeMidtoneHue", "ColorGradeMidtoneSat", "ColorGradeMidtoneLum"),
            (balance.master, "ColorGradeGlobalHue", "ColorGradeGlobalSat", "ColorGradeGlobalLum"),
        ]
        for (zone, hue, sat, lum) in zones where !zone.isIdentity {
            v[hue] = int(hslHue(oklchHue: zone.hue))
            v[sat] = int(zone.amount)
            v[lum] = signed(zone.lightness)
        }
        v["ColorGradeBlending"] = .text("50")
    }

    static func blackAndWhite(_ mono: EditRecipe.BlackAndWhite?, hasBalance: Bool, into v: inout Values) {
        guard let mono, mono.isEnabled else { return }
        v["ConvertToGrayscale"] = .text("True")
        let mix: [(String, Double)] = [
            ("Red", mono.red), ("Orange", (mono.red + mono.yellow) / 2), ("Yellow", mono.yellow),
            ("Green", mono.green), ("Aqua", mono.cyan), ("Blue", mono.blue),
            ("Purple", (mono.blue + mono.magenta) / 2), ("Magenta", mono.magenta),
        ]
        for (name, value) in mix where value != 0 { v["GrayMixer\(name)"] = signed(value) }
        // Split toning shares its keys with the colour grade's wheels: the
        // grade, when there is one, is what the picture mostly is.
        guard !hasBalance else { return }
        if mono.highlightSaturation > 0 {
            v["SplitToningHighlightHue"] = int(hslHue(oklchHue: mono.highlightHue))
            v["SplitToningHighlightSaturation"] = int(mono.highlightSaturation)
        }
        if mono.shadowSaturation > 0 {
            v["SplitToningShadowHue"] = int(hslHue(oklchHue: mono.shadowHue))
            v["SplitToningShadowSaturation"] = int(mono.shadowSaturation)
        }
    }

    static func detail(_ recipe: EditRecipe, into v: inout Values) {
        if let sharpening = recipe.sharpening, sharpening.amount > 0 {
            // Ours runs to 1000 (Capture One's scale); Lightroom's to 150.
            v["Sharpness"] = int(min(sharpening.amount * 0.15, 150))
            v["SharpenRadius"] = .text(String(format: "%+.1f", min(max(sharpening.radius, 0.5), 3)))
            v["SharpenDetail"] = .text("25")
            v["SharpenEdgeMasking"] = int(min(sharpening.threshold * 10, 100))
        }
        if let noise = recipe.noiseReduction {
            if let luminance = noise.luminance { v["LuminanceSmoothing"] = int(luminance) }
            if let color = noise.color { v["ColorNoiseReduction"] = int(color) }
            if let detail = noise.detail { v["LuminanceNoiseReductionDetail"] = int(detail) }
        }
        if let grain = recipe.grain, grain.amount > 0 {
            v["GrainAmount"] = int(grain.amount)
            v["GrainSize"] = int(grain.granularity)
            let roughness: Double = switch grain.kind { case .fine: 25; case .soft: 40; case .harsh: 75; case .film: 50 }
            v["GrainFrequency"] = int(roughness)
        }
        if let fringe = recipe.purpleFringe, fringe.amount > 0 {
            v["DefringePurpleAmount"] = int(fringe.amount / 5)
            v["DefringePurpleHueLo"] = .text("30")
            v["DefringePurpleHueHi"] = .text("70")
        }
        if let vignette = recipe.vignette, !vignette.isIdentity {
            v["PostCropVignetteAmount"] = signed(vignette.amount)
            v["PostCropVignetteMidpoint"] = int(vignette.midpoint)
            v["PostCropVignetteRoundness"] = signed(vignette.roundness)
            v["PostCropVignetteFeather"] = int(vignette.feather)
            v["PostCropVignetteStyle"] = .text("1")
        }
    }

    static func optics(_ recipe: EditRecipe, orientation: Int?, into v: inout Values) {
        if let lens = recipe.lens {
            if lens.distortion != 0 { v["LensManualDistortionAmount"] = signed(lens.distortion) }
            if lens.lightFalloff != 0 { v["VignetteAmount"] = signed(lens.lightFalloff) }
        }
        if let keystone = recipe.keystone, !keystone.isIdentity {
            v["PerspectiveUpright"] = .text("0")
            v["PerspectiveVertical"] = signed(keystone.vertical)
            v["PerspectiveHorizontal"] = signed(keystone.horizontal)
        }
        guard let geometry = recipe.geometry, geometry.quarterTurns % 4 == 0,
              !geometry.flipHorizontal, !geometry.flipVertical, (orientation ?? 1) == 1 else { return }
        if let crop = geometry.crop ?? (geometry.angle != 0 ? .full : nil) {
            v["HasCrop"] = .text("True")
            v["CropTop"] = .text(String(format: "%.6f", crop.y))
            v["CropLeft"] = .text(String(format: "%.6f", crop.x))
            v["CropBottom"] = .text(String(format: "%.6f", crop.y + crop.height))
            v["CropRight"] = .text(String(format: "%.6f", crop.x + crop.width))
            v["CropAngle"] = .text(String(format: "%.2f", geometry.angle))
            v["CropConstrainToWarp"] = .text("1")
        }
    }

    // MARK: - Formatting

    static func signed(_ value: Double) -> XMPSidecar.Value {
        let n = Int(value.rounded())
        return .text(n > 0 ? "+\(n)" : "\(n)")
    }

    static func int(_ value: Double) -> XMPSidecar.Value { .text("\(Int(value.rounded()))") }

    /// Our hues are OKLCh angles; Lightroom's are HSL ones. Through sRGB, at
    /// a mid lightness and chroma that stay in gamut for every hue.
    static func hslHue(oklchHue degrees: Double) -> Double {
        let h = degrees * .pi / 180
        let (L, C) = (0.7, 0.1)
        let a = C * cos(h), b = C * sin(h)
        var l = L + 0.3963377774 * a + 0.2158037573 * b
        var m = L - 0.1055613458 * a - 0.0638541728 * b
        var s = L - 0.0894841775 * a - 1.2914855480 * b
        l = l * l * l; m = m * m * m; s = s * s * s
        let linearR = 4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s
        let linearG = -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s
        let linearB = -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s
        // HSL is defined on display-encoded values.
        func encode(_ x: Double) -> Double { pow(min(max(x, 0), 1), 1 / 2.2) }
        let (r, g, bl) = (encode(linearR), encode(linearG), encode(linearB))
        let maxC = max(r, g, bl), minC = min(r, g, bl)
        let d = maxC - minC
        guard d > 1e-9 else { return 0 }
        var hue: Double
        if maxC == r { hue = (g - bl) / d } else if maxC == g { hue = (bl - r) / d + 2 } else { hue = (r - g) / d + 4 }
        hue *= 60
        return hue < 0 ? hue + 360 : hue
    }
}
