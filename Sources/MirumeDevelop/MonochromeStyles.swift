import Foundation
import MirumeCore

/// The black-and-white styles that ship with the app: looks made of the
/// monochrome toolset's own controls (a curve, grain, structure, adaptive
/// tone, a toning, a colour filter), applied on top of an edit like any
/// saved style and editable afterwards.
///
/// They are written here by description of the look, from what is generally
/// known about slow, medium and fast films, push processing and darkroom
/// toning. None is a copy of another product's preset or film table.
public enum MonochromeStyle: String, Sendable, CaseIterable, Identifiable {
    case neutral
    case fine, classic, pushed
    case softPortrait, dramatic, lowKey, highKey
    case redFilter
    case selenium, sepia, cyanotype

    public var id: String { rawValue }

    /// `edit` with this style on top: the tools the style sets are replaced,
    /// the others are left as they were.
    ///
    /// Structure and toning share one recipe group, and replacing the group
    /// whole made a toning style (Sepia) set every Structure slider back to
    /// zero and a structure style (Dramatic) take the toning off (found
    /// 2026-11-30). Inside that group a style now replaces only the half it
    /// sets. The same for Black & White's split toning, which no style sets.
    public func applied(to edit: EditRecipe, monochromeSensor: Bool) -> EditRecipe {
        let style = recipe(monochromeSensor: monochromeSensor)
        var out = edit.applyingStyle(style)
        if var mine = style.monochrome, let had = edit.monochrome {
            if mine.toning.isIdentity { mine.toning = had.toning }
            if !mine.hasStructure {
                mine.structure = had.structure
                mine.structureShadows = had.structureShadows
                mine.structureMidtones = had.structureMidtones
                mine.structureHighlights = had.structureHighlights
                mine.fineStructure = had.fineStructure
            }
            out.monochrome = mine
        }
        if var mine = style.blackAndWhite, let had = edit.blackAndWhite {
            mine.highlightHue = had.highlightHue
            mine.highlightSaturation = had.highlightSaturation
            mine.shadowHue = had.shadowHue
            mine.shadowSaturation = had.shadowSaturation
            out.blackAndWhite = mine
        }
        return out
    }

    /// The style as a partial recipe. On a file from a monochrome sensor
    /// there is no colour to convert or filter, so the Black & White group
    /// is left out and whatever that group held stays.
    public func recipe(monochromeSensor: Bool) -> EditRecipe {
        var r = EditRecipe()
        var mix = EditRecipe.BlackAndWhite()
        mix.isEnabled = true
        func curve(_ points: [(Double, Double)]) {
            var curves = EditRecipe.Curves()
            curves.luma = points.map { .init($0.0, $0.1) }
            r.curves = curves
        }
        func grain(_ amount: Double, size: Double, hardness: Double) {
            var g = EditRecipe.Grain()
            g.kind = .film; g.amount = amount; g.granularity = size; g.hardness = hardness
            r.grain = g
        }
        func structure(_ master: Double = 0, fine: Double = 0, shadows: Double = 0) {
            var m = r.monochrome ?? .init()
            m.structure = master; m.fineStructure = fine; m.structureShadows = shadows
            r.monochrome = m
        }
        func toning(_ preset: EditRecipe.Toning.Preset) {
            var m = r.monochrome ?? .init()
            m.toning = preset.toning
            r.monochrome = m
        }
        func adaptive(_ edit: (inout EditRecipe.AdaptiveTone) -> Void) {
            var a = EditRecipe.AdaptiveTone()
            edit(&a)
            r.adaptiveTone = a
        }
        func vignette(_ amount: Double) {
            var v = EditRecipe.Vignette()
            v.amount = amount
            r.vignette = v
        }
        func burn(_ strength: Double, size: Double) {
            var b = EditRecipe.BurnEdges()
            let edge = EditRecipe.BurnEdges.Edge(strength: strength, size: size, transition: 100)
            b.left = edge; b.right = edge; b.top = edge; b.bottom = edge
            r.burnEdges = b
        }

        switch self {
        case .neutral:
            break
        case .fine:
            // A slow film: almost no grain, crisp fine detail, a straight, long scale.
            curve([(0, 0), (0.25, 0.235), (0.75, 0.765), (1, 1)])
            grain(12, size: 15, hardness: 30)
            structure(fine: 25)
        case .classic:
            // A medium-speed film in a standard developer: a gentle S, visible but even grain.
            curve([(0, 0), (0.2, 0.17), (0.5, 0.5), (0.8, 0.84), (1, 1)])
            grain(30, size: 40, hardness: 0)
            mix = ColorFilter.yellow.applied(to: mix, strength: 20)
        case .pushed:
            // A fast film pushed two stops: hard contrast, blocked shadows, coarse crisp grain.
            curve([(0, 0), (0.18, 0.09), (0.5, 0.5), (0.78, 0.9), (1, 1)])
            grain(60, size: 75, hardness: 40)
            structure(15)
        case .softPortrait:
            // Open shadows, a soft shoulder, skin a little lighter and smoother.
            curve([(0, 0.02), (0.25, 0.28), (0.75, 0.78), (1, 0.98)])
            grain(15, size: 30, hardness: -40)
            structure(fine: -20)
            mix = ColorFilter.orange.applied(to: mix, strength: 25)
            r.protection = .init(shadows: 30, highlights: 50)
        case .dramatic:
            // Dark sky, strong local contrast, the frame held in by burnt borders.
            structure(35, shadows: 15)
            adaptive { $0.softContrast = 30; $0.amplifyBlacks = 20 }
            burn(35, size: 30)
            mix = ColorFilter.red.applied(to: mix, strength: 35)
            r.protection = .init(shadows: 40, highlights: 40)
        case .lowKey:
            // The picture kept in its dark tones, with detail in them.
            adaptive { $0.dynamicBrightness = -45; $0.amplifyBlacks = 25 }
            structure(shadows: 30)
            vignette(-25)
            r.protection = .init(shadows: 50, highlights: 0)
        case .highKey:
            // Light and airy: the scale lifted, whites near paper white, soft transitions.
            adaptive { $0.dynamicBrightness = 40; $0.amplifyWhites = 25; $0.softContrast = -20 }
            structure(fine: -10)
            r.protection = .init(shadows: 0, highlights: 60)
        case .redFilter:
            // The landscape photographer's filter: black skies, white clouds.
            mix = ColorFilter.red.applied(to: mix, strength: 60)
            curve([(0, 0), (0.25, 0.22), (0.75, 0.79), (1, 1)])
        case .selenium:
            toning(.selenium)
            curve([(0, 0), (0.2, 0.17), (0.5, 0.5), (0.8, 0.83), (1, 1)])
            burn(20, size: 25)
        case .sepia:
            toning(.sepia)
            curve([(0, 0.03), (0.25, 0.27), (0.75, 0.77), (1, 0.97)])
            grain(25, size: 50, hardness: -20)
            vignette(-20)
        case .cyanotype:
            toning(.cyanotype)
            curve([(0, 0.02), (0.3, 0.27), (0.7, 0.76), (1, 0.98)])
        }
        if !monochromeSensor { r.blackAndWhite = mix }
        return r.normalized
    }
}
