import Foundation
import MirumeCore
import MirumeMedia

/// Lightroom / Camera Raw develop settings (`crs:`) as a recipe: the inverse
/// of `CRSMapping`, for "Start from Lightroom Settings".
///
/// Same keys, scalings and signs as `CRSMapping`, read backwards. Approximate
/// like the mapping is: it carries intent, not pixels. A key that is missing,
/// unknown or not a number is ignored, and a number outside a tool's range is
/// clamped; nothing here throws or traps on a bad value.
public enum CRSImport {
    public typealias Values = [String: XMPSidecar.Value]

    /// - Parameters:
    ///   - isRAW: white balance in Kelvin is a RAW property in Lightroom; for
    ///     anything else it is relative, and is not imported.
    ///   - orientation: the file's EXIF orientation. Lightroom's crop is in
    ///     the camera's unrotated frame, so it is imported only for upright.
    public static func recipe(from values: Values, isRAW: Bool, orientation: Int?) -> EditRecipe {
        var recipe = EditRecipe()

        // White balance.
        if isRAW, text(values, "WhiteBalance") != "As Shot", let kelvin = number(values, "Temperature") {
            let range = EditRecipe.WhiteBalance.temperatureRange
            let tints = EditRecipe.WhiteBalance.tintRange
            recipe.whiteBalance = .init(
                temperature: min(max(kelvin, range.lowerBound), range.upperBound),
                tint: number(values, "Tint").map { min(max($0, tints.lowerBound), tints.upperBound) })
        }

        // Exposure, contrast, saturation.
        var exposure = EditRecipe.Exposure()
        var touched = false
        if let v = number(values, "Exposure2012") { exposure.exposure = clamp(v, -4, 4); touched = true }
        if let v = number(values, "Contrast2012") { exposure.contrast = clamp(v, -100, 100); touched = true }
        if let v = number(values, "Saturation") { exposure.saturation = clamp(v, -100, 100); touched = true }
        if touched { recipe.exposure = exposure }

        // Highlights recover with a negative value in Lightroom, a positive here.
        var hdr = EditRecipe.HighDynamicRange()
        touched = false
        if let v = number(values, "Highlights2012") { hdr.highlights = clamp(-v, -100, 100); touched = true }
        if let v = number(values, "Shadows2012") { hdr.shadows = clamp(v, -100, 100); touched = true }
        if let v = number(values, "Whites2012") { hdr.whites = clamp(v, -100, 100); touched = true }
        if let v = number(values, "Blacks2012") { hdr.blacks = clamp(v, -100, 100); touched = true }
        if touched { recipe.highDynamicRange = hdr }

        var clarity = EditRecipe.Clarity()
        touched = false
        if let v = number(values, "Clarity2012") { clarity.clarity = clamp(v, -100, 100); touched = true }
        if let v = number(values, "Texture") { clarity.structure = clamp(v, -100, 100); touched = true }
        if touched { recipe.clarity = clarity }

        if let v = number(values, "Dehaze") {
            var dehaze = EditRecipe.Dehaze()
            dehaze.amount = clamp(v, -100, 100)
            recipe.dehaze = dehaze
        }

        recipe.curves = curves(values)
        recipe.colorEditor = colorEditor(values)
        let grayscale = flag(values, "ConvertToGrayscale") ?? false
        recipe.colorBalance = colorBalance(values, splitToning: !grayscale)
        if grayscale { recipe.blackAndWhite = blackAndWhite(values) }
        detail(values, into: &recipe)
        optics(values, orientation: orientation, into: &recipe)
        return recipe.normalized
    }

    // MARK: - Groups

    static func curves(_ values: Values) -> EditRecipe.Curves? {
        var curves = EditRecipe.Curves()
        var any = false
        for (key, path) in [("ToneCurvePV2012", \EditRecipe.Curves.rgb), ("ToneCurvePV2012Red", \.red),
                            ("ToneCurvePV2012Green", \.green), ("ToneCurvePV2012Blue", \.blue)] {
            guard case .list(let items)? = values[key] else { continue }
            var points: [EditRecipe.Curves.Point] = []
            for item in items {
                let parts = item.split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }
                guard parts.count == 2, let x = Double(parts[0]), let y = Double(parts[1]),
                      x.isFinite, y.isFinite else { continue }
                points.append(.init(clamp(x / 255, 0, 1), clamp(y / 255, 0, 1)))
            }
            // A curve needs its ends; keep it sorted and strictly increasing in x.
            points.sort { $0.x < $1.x }
            points = points.enumerated().filter { $0.offset == 0 || $0.element.x > points[$0.offset - 1].x }.map(\.element)
            guard points.count >= 2 else { continue }
            curves[keyPath: path] = points
            any = true
        }
        return any ? curves : nil
    }

    static func colorEditor(_ values: Values) -> EditRecipe.ColorEditor? {
        var editor = EditRecipe.ColorEditor()
        for (band, name) in CRSMapping.bandNames {
            var adjustment = EditRecipe.ColorAdjustment()
            if let v = number(values, "HueAdjustment\(name)") { adjustment.hue = clamp(v, -100, 100) / 100 * 30 }
            if let v = number(values, "SaturationAdjustment\(name)") { adjustment.saturation = clamp(v, -100, 100) }
            if let v = number(values, "LuminanceAdjustment\(name)") { adjustment.lightness = clamp(v, -100, 100) }
            editor[band] = adjustment
        }
        return editor.isIdentity ? nil : editor
    }

    static func colorBalance(_ values: Values, splitToning: Bool) -> EditRecipe.ColorBalance? {
        func zone(hue: String, sat: String, lum: String) -> EditRecipe.ColorBalance.Zone {
            var zone = EditRecipe.ColorBalance.Zone()
            if let v = number(values, hue) { zone.hue = oklchHue(forHSLHue: v) }
            if let v = number(values, sat) { zone.amount = clamp(v, 0, 100) }
            if let v = number(values, lum) { zone.lightness = clamp(v, -100, 100) }
            return zone
        }
        var balance = EditRecipe.ColorBalance()
        // On a grayscale picture the split-toning keys are the B&W tint.
        if splitToning {
            balance.shadows = zone(hue: "SplitToningShadowHue", sat: "SplitToningShadowSaturation", lum: "ColorGradeShadowLum")
            balance.highlights = zone(hue: "SplitToningHighlightHue", sat: "SplitToningHighlightSaturation",
                                      lum: "ColorGradeHighlightLum")
        } else {
            for (path, key) in [(\EditRecipe.ColorBalance.shadows, "ColorGradeShadowLum"),
                                (\.highlights, "ColorGradeHighlightLum")] {
                if let v = number(values, key) { balance[keyPath: path].lightness = clamp(v, -100, 100) }
            }
        }
        balance.midtones = zone(hue: "ColorGradeMidtoneHue", sat: "ColorGradeMidtoneSat", lum: "ColorGradeMidtoneLum")
        balance.master = zone(hue: "ColorGradeGlobalHue", sat: "ColorGradeGlobalSat", lum: "ColorGradeGlobalLum")
        return balance.isIdentity ? nil : balance
    }

    static func blackAndWhite(_ values: Values) -> EditRecipe.BlackAndWhite {
        var mono = EditRecipe.BlackAndWhite()
        mono.isEnabled = true
        func mix(_ name: String) -> Double { clamp(number(values, "GrayMixer\(name)") ?? 0, -100, 100) }
        mono.red = mix("Red")
        mono.yellow = mix("Yellow")
        mono.green = mix("Green")
        mono.cyan = mix("Aqua")
        mono.blue = mix("Blue")
        mono.magenta = mix("Magenta")
        if let v = number(values, "SplitToningHighlightSaturation") { mono.highlightSaturation = clamp(v, 0, 100) }
        if let v = number(values, "SplitToningHighlightHue") { mono.highlightHue = oklchHue(forHSLHue: v) }
        if let v = number(values, "SplitToningShadowSaturation") { mono.shadowSaturation = clamp(v, 0, 100) }
        if let v = number(values, "SplitToningShadowHue") { mono.shadowHue = oklchHue(forHSLHue: v) }
        return mono
    }

    static func detail(_ values: Values, into recipe: inout EditRecipe) {
        if let v = number(values, "Sharpness"), v > 0 {
            var sharpening = EditRecipe.Sharpening()
            sharpening.amount = clamp(v / 0.15, 0, 1000)
            if let r = number(values, "SharpenRadius") {
                sharpening.radius = clamp(r, EditRecipe.Sharpening.radiusRange.lowerBound, EditRecipe.Sharpening.radiusRange.upperBound)
            }
            if let m = number(values, "SharpenEdgeMasking") {
                sharpening.threshold = clamp(m / 10, EditRecipe.Sharpening.thresholdRange.lowerBound,
                                             EditRecipe.Sharpening.thresholdRange.upperBound)
            }
            recipe.sharpening = sharpening
        }

        var noise = EditRecipe.NoiseReduction()
        var touched = false
        if let v = number(values, "LuminanceSmoothing") { noise.luminance = clamp(v, 0, 100); touched = true }
        if let v = number(values, "ColorNoiseReduction") { noise.color = clamp(v, 0, 100); touched = true }
        if let v = number(values, "LuminanceNoiseReductionDetail") { noise.detail = clamp(v, 0, 100); touched = true }
        if touched { recipe.noiseReduction = noise }

        if let v = number(values, "GrainAmount"), v > 0 {
            var grain = EditRecipe.Grain()
            grain.amount = clamp(v, 0, 100)
            if let size = number(values, "GrainSize") { grain.granularity = clamp(size, 0, 100) }
            // The mapping writes 25 / 40 / 75: the nearest of them.
            let roughness = number(values, "GrainFrequency") ?? 25
            grain.kind = roughness < 32.5 ? .fine : (roughness < 57.5 ? .soft : .harsh)
            recipe.grain = grain
        }

        if let v = number(values, "DefringePurpleAmount"), v > 0 {
            var fringe = EditRecipe.PurpleFringe()
            fringe.amount = clamp(v * 5, 0, 100)
            recipe.purpleFringe = fringe
        }

        var vignette = EditRecipe.Vignette()
        touched = false
        if let v = number(values, "PostCropVignetteAmount") { vignette.amount = clamp(v, -100, 100); touched = true }
        if touched {
            if let v = number(values, "PostCropVignetteMidpoint") { vignette.midpoint = clamp(v, 0, 100) }
            if let v = number(values, "PostCropVignetteRoundness") { vignette.roundness = clamp(v, -100, 100) }
            if let v = number(values, "PostCropVignetteFeather") { vignette.feather = clamp(v, 0, 100) }
            recipe.vignette = vignette
        }
    }

    static func optics(_ values: Values, orientation: Int?, into recipe: inout EditRecipe) {
        var lens = EditRecipe.LensCorrection()
        var touched = false
        if let v = number(values, "LensManualDistortionAmount") { lens.distortion = clamp(v, -100, 100); touched = true }
        if let v = number(values, "VignetteAmount") { lens.lightFalloff = clamp(v, -100, 100); touched = true }
        if touched { recipe.lens = lens }

        var keystone = EditRecipe.Keystone()
        touched = false
        if let v = number(values, "PerspectiveVertical") { keystone.vertical = clamp(v, -100, 100); touched = true }
        if let v = number(values, "PerspectiveHorizontal") { keystone.horizontal = clamp(v, -100, 100); touched = true }
        if touched { recipe.keystone = keystone }

        // Lightroom's crop is in the unrotated frame: only for an upright file.
        guard (orientation ?? 1) == 1 else { return }
        var geometry = EditRecipe.Geometry()
        var framed = false
        if let angle = number(values, "CropAngle"), abs(angle) >= 0.005 {
            geometry.angle = clamp(angle, -45, 45)
            framed = true
        }
        if flag(values, "HasCrop") ?? false,
           let top = number(values, "CropTop"), let left = number(values, "CropLeft"),
           let bottom = number(values, "CropBottom"), let right = number(values, "CropRight") {
            let (t, l) = (clamp(top, 0, 1), clamp(left, 0, 1))
            let (b, r) = (clamp(bottom, 0, 1), clamp(right, 0, 1))
            if b - t > 0.001, r - l > 0.001 {
                let rect = NormalizedRect(x: l, y: t, width: r - l, height: b - t)
                // The whole frame is "no crop", which with an angle means
                // the inscribed rectangle (what the mapping wrote it for).
                let whole = rect.x < 1e-4 && rect.y < 1e-4 && rect.width > 0.9999 && rect.height > 0.9999
                if !whole {
                    geometry.crop = rect
                    framed = true
                }
            }
        }
        if framed { recipe.geometry = geometry }
    }

    // MARK: - Reading values

    /// "+0.50", "-5", " 12 " and "1,5" alike; nil for anything else.
    static func number(_ values: Values, _ key: String) -> Double? {
        guard case .text(let raw)? = values[key] else { return nil }
        var text = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        if text.hasPrefix("+") { text.removeFirst() }
        if !text.contains("."), text.filter({ $0 == "," }).count == 1 { text = text.replacingOccurrences(of: ",", with: ".") }
        guard let value = Double(text), value.isFinite else { return nil }
        return value
    }

    static func text(_ values: Values, _ key: String) -> String? {
        guard case .text(let text)? = values[key] else { return nil }
        return text.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    /// Lightroom writes "True" / "False"; some tools write 1 / 0.
    static func flag(_ values: Values, _ key: String) -> Bool? {
        switch text(values, key)?.lowercased() {
        case "true", "1": true
        case "false", "0": false
        default: nil
        }
    }

    private static func clamp(_ value: Double, _ lower: Double, _ upper: Double) -> Double {
        min(max(value, lower), upper)
    }

    // MARK: - Hue

    /// `CRSMapping.hslHue(oklchHue:)` sampled every quarter degree, to invert
    /// by nearest match.
    private static let hueTable: [Double] = (0..<1440).map { CRSMapping.hslHue(oklchHue: Double($0) / 4) }

    /// The OKLCh hue whose Lightroom (HSL) hue is nearest `hsl`.
    static func oklchHue(forHSLHue hsl: Double) -> Double {
        guard hsl.isFinite else { return 0 }
        let target = ((hsl.truncatingRemainder(dividingBy: 360)) + 360).truncatingRemainder(dividingBy: 360)
        var best = 0, bestDistance = Double.infinity
        for (index, value) in hueTable.enumerated() {
            let d = abs(value - target)
            let distance = min(d, 360 - d)
            if distance < bestDistance {
                bestDistance = distance
                best = index
            }
        }
        return Double(best) / 4
    }
}
