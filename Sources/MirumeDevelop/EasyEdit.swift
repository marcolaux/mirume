import CoreGraphics
import Foundation
import MirumeCore

/// The Edit face's Easy mode (docs/EDIT-MODES-PLAN.md): what Easy shows of
/// a recipe (its controls are data, in `EasyControls.swift`), what only a
/// compact row can name and how its Reset takes those away, and the
/// mappings behind Easy's relative sliders.
///
/// Easy has no model of its own: it is a view onto the same `EditRecipe` as
/// Advanced. Everything here is pure, so the rules are tested in the package;
/// the app only draws them (it has no test target).
public enum EasyEdit {
    /// What the picture is, as far as Easy's rules care.
    public struct Context: Sendable, Hashable {
        public var isRAW: Bool
        public var isVideo: Bool
        /// A RAW from a sensor without a colour filter array (`MonochromeSensor`).
        public var isMonochromeSensor: Bool
        /// The camera's own white balance: what Warmth and Tint 0 mean on a
        /// RAW. Nil on a RAW leaves both sliders off, as Advanced does.
        public var asShot: EditRecipe.WhiteBalance?
        /// The RAW decoder's own noise reduction and moiré, where those
        /// sliders stand while the recipe leaves them to it (nil fields).
        public var decoderNoise: EditRecipe.NoiseReduction?
        public var decoderMoire: Double?

        public init(isRAW: Bool = false, isVideo: Bool = false, isMonochromeSensor: Bool = false,
                    asShot: EditRecipe.WhiteBalance? = nil, decoderNoise: EditRecipe.NoiseReduction? = nil,
                    decoderMoire: Double? = nil) {
            self.isRAW = isRAW
            self.isVideo = isVideo
            self.isMonochromeSensor = isMonochromeSensor
            self.asShot = asShot
            self.decoderNoise = decoderNoise
            self.decoderMoire = decoderMoire
        }
    }

    /// One adjustment with no Easy-sized control: what the compact row
    /// names, with Show in Advanced and Reset. Everything else Easy does not
    /// show by default appears as its own control once it is in use
    /// (`shownControls`).
    public enum Item: Hashable, Sendable {
        /// A tool whose controls are editors, not sliders: the curve, the
        /// colour wheels, the colour editor's ranges, the levels (but Fade),
        /// Burn Edges, and the layer-only smoothing.
        case tool(EditRecipe.Tool)
        /// A layer, other than the skin layer Easy's Skin Smoothing drives.
        case layer(UUID)
        /// An enabled LUT after the first, by its index in the stack.
        case look(Int)
    }

    // MARK: - Which tools count here

    /// Tools that work on a colour filter array's colour: a monochrome
    /// sensor's file has nothing for them, and Advanced does not show them.
    public static let colourOnlyTools: Set<EditRecipe.Tool> = [
        .whiteBalance, .colorBalance, .colorEditor, .blackAndWhite, .moire, .purpleFringe,
    ]

    /// Whether a tool matters at all for this picture: a clip takes only
    /// `videoTools`, and a monochrome sensor's file has no colour tools.
    /// What the picture ignores, Advanced does not show either.
    public static func isCountable(_ tool: EditRecipe.Tool, _ context: Context) -> Bool {
        if context.isVideo, !EditRecipe.videoTools.contains(tool) { return false }
        if context.isMonochromeSensor, colourOnlyTools.contains(tool) { return false }
        return true
    }

    /// How Easy can show a tool. Exhaustive on purpose: a new tool does not
    /// compile until somebody decides.
    public enum Coverage: Sendable {
        /// Every field has a control in the catalogue (`Control`).
        case controls
        /// No Easy-sized control: the row names it (Fade aside, for levels).
        case row
        /// Its first entry has controls, every further one is a row item:
        /// the LUT stack's slot 1, Easy's own skin layer.
        case firstHasControls
    }

    public static func coverage(_ tool: EditRecipe.Tool) -> Coverage {
        switch tool {
        case .levels, .curves, .colorBalance, .colorEditor, .burnEdges, .smoothing:
            return .row
        case .lut, .layers:
            return .firstHasControls
        case .base, .whiteBalance, .exposure, .highDynamicRange, .geometry, .blackAndWhite, .lookMatch, .clarity, .dehaze,
             .vignette, .sharpening, .noiseReduction, .grain, .purpleFringe, .moire, .lens, .keystone, .monochrome,
             .protection, .adaptiveTone:
            return .controls
        }
    }

    /// The adjustments with no Easy-sized control, in `Tool.allCases`
    /// order, then the layers in stack order: the compact row.
    public static func unshowableItems(in recipe: EditRecipe, _ context: Context) -> [Item] {
        let r = recipe.normalized
        var items: [Item] = []
        for tool in EditRecipe.Tool.allCases where isCountable(tool, context) {
            switch tool {
            case .levels:
                guard var levels = r.levels else { continue }
                // Output black is Fade, Easy's own.
                levels.rgb.outputBlack = 0
                if !levels.isIdentity { items.append(.tool(.levels)) }
            case .curves:
                if !(r.curves?.isIdentity ?? true) { items.append(.tool(.curves)) }
            case .colorBalance:
                if !(r.colorBalance?.isIdentity ?? true) { items.append(.tool(.colorBalance)) }
            case .colorEditor:
                if !(r.colorEditor?.isIdentity ?? true) { items.append(.tool(.colorEditor)) }
            case .burnEdges:
                if !(r.burnEdges?.isIdentity ?? true) { items.append(.tool(.burnEdges)) }
            case .smoothing:
                if let smoothing = r.smoothing, smoothing != EditRecipe.Smoothing() { items.append(.tool(.smoothing)) }
            case .lut:
                let stack = r.luts ?? []
                items += stack.indices.filter { $0 >= 1 && stack[$0].isEnabled }.map { Item.look($0) }
            default:
                break
            }
        }
        if isCountable(.layers, context) {
            for layer in r.layers ?? [] where !isEasySkinLayer(layer) {
                items.append(.layer(layer.id))
            }
        }
        return items
    }

    /// The row's Reset: every item it names back to its default, every
    /// control kept, as one recipe (one undo step).
    public static func resettingUnshowable(_ recipe: EditRecipe, _ context: Context) -> EditRecipe {
        var r = recipe.normalized
        var looks: Set<Int> = []
        var layers: Set<UUID> = []
        for item in unshowableItems(in: r, context) {
            switch item {
            case .tool(.levels):
                var kept = EditRecipe.Levels()
                kept.rgb.outputBlack = r.levels?.rgb.outputBlack ?? 0
                r.levels = kept
            case .tool(.curves): r.curves = nil
            case .tool(.colorBalance): r.colorBalance = nil
            case .tool(.colorEditor): r.colorEditor = nil
            case .tool(.burnEdges): r.burnEdges = nil
            case .tool(.smoothing): r.smoothing = nil
            case .tool: break
            case .look(let index): looks.insert(index)
            case .layer(let id): layers.insert(id)
            }
        }
        if !looks.isEmpty, let stack = r.luts {
            let kept = stack.enumerated().filter { !looks.contains($0.offset) }.map(\.element)
            r.luts = kept.isEmpty ? nil : kept
        }
        if !layers.isEmpty, let stack = r.layers {
            let kept = stack.filter { !layers.contains($0.id) }
            r.layers = kept.isEmpty ? nil : kept
        }
        return r.normalized
    }

    /// A black-and-white picture, by any of the three routes: the sensor,
    /// the B&W switch, or a toning (a toned picture is a monochrome one).
    public static func isMonochrome(_ recipe: EditRecipe, _ context: Context) -> Bool {
        context.isMonochromeSensor || recipe.blackAndWhite?.isEnabled == true
            || !(recipe.monochrome?.toning.isIdentity ?? true)
    }

    /// The one layer Easy's Skin Smoothing slider keeps: "Portrait · Skin"
    /// on every face, plain, with smoothing alone at the default texture.
    /// Anything refined in Advanced makes it an ordinary layer the row names.
    public static func isEasySkinLayer(_ layer: EditRecipe.Layer) -> Bool {
        guard isSkinLayer(layer), layer.isEnabled, layer.opacity == 100, layer.retouch == nil,
              layer.mask.feather == 0, let component = layer.mask.components.first,
              component.mode == .add, !component.isInverted, component.feather == 0
        else { return false }
        let adjustments = layer.adjustments.layerAdjustments
        guard let smoothing = adjustments.smoothing, smoothing.amount > 0,
              smoothing.texture == PortraitAdjustments.defaultTexture
        else { return false }
        var expected = EditRecipe()
        expected.smoothing = smoothing
        return adjustments == expected.layerAdjustments
    }

    /// The Portrait tab's layer for skin on every face, whatever it carries.
    static func isSkinLayer(_ layer: EditRecipe.Layer) -> Bool {
        guard layer.isPortrait, case .face(let region) = layer.mask.components.first?.shape else { return false }
        return region == EditRecipe.FaceRegion(part: .skin, face: nil)
    }

    // MARK: - Toning

    /// The preset a toning is, or nil for a custom one. No strength is the
    /// neutral preset, whatever its hues say.
    public static func toningPreset(_ toning: EditRecipe.Toning) -> EditRecipe.Toning.Preset? {
        if toning.isIdentity { return .neutral }
        return EditRecipe.Toning.Preset.allCases.first { $0.toning == toning }
    }

    // MARK: - Grain

    /// Easy's grain: the print-like film grain at its middle size, which the
    /// shipped B&W styles use too (`MonochromeStyles`).
    public static let easyGrain: EditRecipe.Grain = {
        var grain = EditRecipe.Grain()
        grain.kind = .film
        grain.granularity = 50
        grain.hardness = 0
        return grain
    }()

    /// Grain's Impact from Easy. A group with no amount is a new grain, so it
    /// starts as Easy's film grain rather than the shape Advanced left there.
    public static func settingGrain(_ amount: Double, in recipe: EditRecipe) -> EditRecipe {
        var r = recipe
        var grain = r.grain ?? easyGrain
        if grain.amount == 0 { grain = easyGrain }
        grain.amount = amount
        r.grain = grain
        return r
    }

    // MARK: - Warmth and Tint

    /// −100…100 each, 0 being as shot on a RAW and neutral otherwise.
    public static let warmthRange: ClosedRange<Double> = -100...100
    public static let tintRange: ClosedRange<Double> = -100...100
    /// Recipe tint units per Tint step.
    public static let tintStep = 1.5
    /// Kelvin of a still's or a clip's neutral: no shift.
    public static let neutralTemperature = 6500.0

    /// What Warmth 0 means: as shot on a RAW, 6500 K otherwise. Nil on a RAW
    /// without as-shot values.
    public static func referenceTemperature(_ context: Context) -> Double? {
        context.isRAW ? context.asShot?.temperature : neutralTemperature
    }

    /// What Tint 0 means: as shot on a RAW, 0 otherwise.
    public static func referenceTint(_ context: Context) -> Double? {
        context.isRAW ? context.asShot?.tint : 0
    }

    /// Whether Warmth and Tint can be used: not on a RAW whose camera
    /// values are unknown.
    public static func canSetWhiteBalance(_ context: Context) -> Bool {
        referenceTemperature(context) != nil && referenceTint(context) != nil
    }

    /// Warmth in mireds from the reference: one step is one mired, and
    /// higher Kelvin is warmer, as Advanced's blue-to-yellow track shows.
    public static func warmth(in recipe: EditRecipe, _ context: Context) -> Double {
        guard let reference = referenceTemperature(context), reference > 0 else { return 0 }
        let temperature = recipe.whiteBalance?.temperature ?? reference
        guard temperature > 0 else { return 0 }
        return 1e6 / reference - 1e6 / temperature
    }

    public static func settingWarmth(_ warmth: Double, in recipe: EditRecipe, _ context: Context) -> EditRecipe {
        guard let reference = referenceTemperature(context), reference > 0 else { return recipe }
        var balance = recipe.whiteBalance ?? .init()
        let range = EditRecipe.WhiteBalance.temperatureRange
        let mired = 1e6 / reference - warmth
        balance.temperature = mired > 0 ? min(max(1e6 / mired, range.lowerBound), range.upperBound) : range.upperBound
        // As Advanced: on a RAW, setting one of the pair fills the other with
        // the camera's.
        if context.isRAW, balance.tint == nil { balance.tint = referenceTint(context) }
        return storing(balance, in: recipe, context)
    }

    public static func tint(in recipe: EditRecipe, _ context: Context) -> Double {
        guard let reference = referenceTint(context) else { return 0 }
        return ((recipe.whiteBalance?.tint ?? reference) - reference) / tintStep
    }

    public static func settingTint(_ tint: Double, in recipe: EditRecipe, _ context: Context) -> EditRecipe {
        guard let reference = referenceTint(context) else { return recipe }
        var balance = recipe.whiteBalance ?? .init()
        let range = EditRecipe.WhiteBalance.tintRange
        balance.tint = min(max(reference + tintStep * tint, range.lowerBound), range.upperBound)
        if context.isRAW, balance.temperature == nil { balance.temperature = referenceTemperature(context) }
        return storing(balance, in: recipe, context)
    }

    /// A balance back at the reference is "as shot" again: nil, so a slider
    /// returned to 0 leaves the tool untouched rather than set to its default.
    private static func storing(_ balance: EditRecipe.WhiteBalance, in recipe: EditRecipe,
                                _ context: Context) -> EditRecipe {
        var r = recipe
        let temperature = referenceTemperature(context)
        let tint = referenceTint(context)
        let atTemperature = balance.temperature.map { t in temperature.map { abs($0 - t) < 1e-6 } ?? false } ?? true
        let atTint = balance.tint.map { t in tint.map { abs($0 - t) < 1e-9 } ?? false } ?? true
        r.whiteBalance = atTemperature && atTint ? nil : balance
        return r
    }

    // MARK: - Fade

    /// 0…100 on the slider.
    public static let fadeRange: ClosedRange<Double> = 0...100
    /// The output black Fade 100 lifts to: a guess, to be judged by eye.
    public static let fadeCeiling = 0.20

    /// Fade is the RGB levels' output black: one scalar at the head of the
    /// tone chain that reads back exactly and never touches the curve.
    public static func fade(in recipe: EditRecipe) -> Double {
        (recipe.levels?.rgb.outputBlack ?? 0) / fadeCeiling * 100
    }

    public static func settingFade(_ fade: Double, in recipe: EditRecipe) -> EditRecipe {
        var r = recipe
        var levels = r.levels ?? .init()
        levels.rgb.outputBlack = max(fade, 0) / 100 * fadeCeiling
        r.levels = levels.isIdentity ? nil : levels
        return r
    }

    // MARK: - Crop presets

    /// Easy's crop chips: one per shape, with a portrait/landscape toggle
    /// that turns 4:5 into 5:4. Original and 1:1 ignore the toggle.
    public enum CropPreset: String, CaseIterable, Sendable {
        case original, square, fourFive, threeFour, nineSixteen, twoThree

        /// Short side and long side; nil keeps the whole frame.
        private var sides: (short: Int, long: Int)? {
            switch self {
            case .original: nil
            case .square: (1, 1)
            case .fourFive: (4, 5)
            case .threeFour: (3, 4)
            case .nineSixteen: (9, 16)
            case .twoThree: (2, 3)
            }
        }

        public var followsOrientation: Bool { self != .original && self != .square }

        /// Width over height in that orientation; nil for Original. The
        /// same values Advanced's chips compute (4.0 / 5, …), so the crop
        /// lock reads alike whichever set the shape.
        public func aspect(portrait: Bool) -> Double? {
            guard let sides else { return nil }
            return portrait ? Double(sides.short) / Double(sides.long) : Double(sides.long) / Double(sides.short)
        }

        /// The chip's ratio, "4:5" or "5:4"; nil for Original, which has a word.
        public func ratio(portrait: Bool) -> String? {
            guard let sides else { return nil }
            if sides.short == sides.long { return "1:1" }
            return portrait ? "\(sides.short):\(sides.long)" : "\(sides.long):\(sides.short)"
        }
    }

    /// Whether the frame stands upright once its quarter turns are applied:
    /// what the orientation toggle starts at. A square counts as landscape.
    public static func isPortrait(_ size: CGSize, quarterTurns: Int) -> Bool {
        let turned = quarterTurns % 2 == 1 ? CGSize(width: size.height, height: size.width) : size
        return turned.height > turned.width
    }

    /// The largest centred crop of `aspect` (width over height) inside the
    /// frame as `geometry` turns and straightens it: what a preset chip
    /// makes, in both Easy and Advanced. `size` is the oriented picture
    /// before the recipe's quarter turns.
    public static func centredCrop(aspect: Double, size: CGSize, geometry: EditRecipe.Geometry) -> NormalizedRect {
        let turned = geometry.quarterTurns % 2 == 1 ? CGSize(width: size.height, height: size.width) : size
        let width = Double(turned.width), height = Double(turned.height)
        guard width > 0, height > 0, aspect > 0 else { return .full }
        var w = width, h = width / aspect
        if h > height { h = height; w = height * aspect }
        let nw = w / width, nh = h / height
        let raw = NormalizedRect(x: (1 - nw) / 2, y: (1 - nh) / 2, width: nw, height: nh)
        return GeometryMath.constrainCrop(raw, angle: geometry.angle, size: turned)
    }

    // MARK: - Show: where Advanced keeps an item

    /// Advanced's tabs, by the app's raw values.
    public enum Tab: String, Sendable, CaseIterable {
        case base, geometry, adjust, color, looks, portrait, detail
    }

    /// Where Show lands: a tab, and the section to unfold and scroll to.
    public struct Place: Sendable, Hashable {
        public var tab: Tab
        /// The `ToolSection` id; nil stays at the top.
        public var section: String?

        public init(tab: Tab, section: String?) {
            self.tab = tab
            self.section = section
        }
    }

    public static func place(of item: Item, in recipe: EditRecipe) -> Place {
        switch item {
        case .look:
            return Place(tab: .looks, section: "lutStack")
        case .layer(let id):
            let portrait = recipe.layers?.first { $0.id == id }?.isPortrait ?? false
            return Place(tab: portrait ? .portrait : .adjust, section: nil)
        case .tool(let tool):
            switch tool {
            case .base: return Place(tab: .base, section: "base")
            case .whiteBalance: return Place(tab: .adjust, section: "wb")
            case .exposure: return Place(tab: .adjust, section: "exposure")
            case .highDynamicRange: return Place(tab: .adjust, section: "hdr")
            case .levels: return Place(tab: .adjust, section: "levels")
            case .curves: return Place(tab: .adjust, section: "curve")
            case .geometry: return Place(tab: .geometry, section: "rotation")
            case .colorBalance: return Place(tab: .color, section: "colorBalance")
            case .colorEditor: return Place(tab: .color, section: "colorEditor")
            case .blackAndWhite: return Place(tab: .color, section: "blackAndWhite")
            case .lut: return Place(tab: .looks, section: "lutStack")
            case .lookMatch: return Place(tab: .looks, section: "matchLook")
            case .clarity: return Place(tab: .adjust, section: "clarity")
            case .dehaze: return Place(tab: .adjust, section: "dehaze")
            case .vignette: return Place(tab: .adjust, section: "vignette")
            case .sharpening: return Place(tab: .detail, section: "sharpening")
            case .noiseReduction: return Place(tab: .detail, section: "noiseReduction")
            case .grain: return Place(tab: .detail, section: "grain")
            case .purpleFringe: return Place(tab: .detail, section: "purpleFringe")
            case .moire: return Place(tab: .detail, section: "moire")
            case .lens: return Place(tab: .geometry, section: "lens")
            case .keystone: return Place(tab: .geometry, section: "keystone")
            case .layers: return Place(tab: .adjust, section: nil)
            case .smoothing: return Place(tab: .portrait, section: nil)
            case .monochrome: return Place(tab: .color, section: "tonalStructure")
            case .protection: return Place(tab: .adjust, section: "protection")
            case .adaptiveTone: return Place(tab: .adjust, section: "adaptiveTone")
            case .burnEdges: return Place(tab: .adjust, section: "burnEdges")
            }
        }
    }
}

/// The E key: the first press shows the Edit face (opening the panel if it
/// was closed), the second puts back exactly what the first found.
public enum EditFaceKey {
    /// The panel's face and whether it is open.
    public struct State: Sendable, Hashable {
        public var isEditFace: Bool
        public var isPanelShown: Bool

        public init(isEditFace: Bool, isPanelShown: Bool) {
            self.isEditFace = isEditFace
            self.isPanelShown = isPanelShown
        }
    }

    /// What one press of E leads to, and what the next press should restore.
    /// Leaving Edit with nothing remembered (the face was chosen with the
    /// pill) goes to the Info face, the panel staying open.
    public static func press(_ current: State, remembered: State?) -> (next: State, remember: State?) {
        if current.isEditFace, current.isPanelShown {
            return (remembered ?? State(isEditFace: false, isPanelShown: true), nil)
        }
        return (State(isEditFace: true, isPanelShown: true), current)
    }
}
