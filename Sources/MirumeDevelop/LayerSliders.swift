import CoreGraphics
import Foundation
import MirumeCore

// The sliders a layer shows on the picture, beside its selection: a short
// list that is always there, plus whatever else the layer has been given.
// Pure rules here, so the app's view only draws them (the app has no test
// target).

/// One slider of a layer's adjustments that can sit on the picture.
///
/// Only single numbers qualify. A curve, levels or the colour editor show as
/// a chip instead (`LayerSliderStack.chips`).
public enum LayerSlider: String, Sendable, Hashable, Codable, CaseIterable {
    // The order is the order on the picture.
    case exposure, contrast, highlights, shadows, structure, saturation
    case brightness, whites, blacks, clarity, dehaze, fineStructure
    case dynamicBrightness, amplifyWhites, amplifyBlacks, softContrast
    // Every other single number a layer's tools hold, so that whatever is
    // moved in the panel can join the list (the user, 2026-11-30).
    case structureShadows, structureMidtones, structureHighlights, clarityStructure, smoothing

    public var range: ClosedRange<Double> {
        switch self {
        case .exposure: EditRecipe.Exposure.exposureRange
        case .amplifyWhites, .amplifyBlacks: EditRecipe.AdaptiveTone.amountRange
        case .smoothing: 0...100
        default: -100...100
        }
    }

    /// Decimal places shown.
    public var precision: Int { self == .exposure ? 2 : 0 }

    /// The tool group the value lives in.
    public var tool: EditRecipe.Tool {
        switch self {
        case .exposure, .contrast, .saturation, .brightness: .exposure
        case .highlights, .shadows, .whites, .blacks: .highDynamicRange
        case .clarity, .clarityStructure: .clarity
        case .dehaze: .dehaze
        case .structure, .fineStructure, .structureShadows, .structureMidtones, .structureHighlights: .monochrome
        case .smoothing: .smoothing
        case .dynamicBrightness, .amplifyWhites, .amplifyBlacks, .softContrast: .adaptiveTone
        }
    }

    /// Does nothing on a picture without colour.
    public var needsColor: Bool { self == .saturation }

    /// Shown with its sign turned, as the panel shows it: the recipe's
    /// highlights are a recovery (positive darkens), the slider's right is
    /// brighter like every other.
    public var isNegatedOnScreen: Bool { self == .highlights }

    public func value(in adjustments: EditRecipe) -> Double {
        switch self {
        case .exposure: adjustments.exposure?.exposure ?? 0
        case .contrast: adjustments.exposure?.contrast ?? 0
        case .brightness: adjustments.exposure?.brightness ?? 0
        case .saturation: adjustments.exposure?.saturation ?? 0
        case .highlights: adjustments.highDynamicRange?.highlights ?? 0
        case .shadows: adjustments.highDynamicRange?.shadows ?? 0
        case .whites: adjustments.highDynamicRange?.whites ?? 0
        case .blacks: adjustments.highDynamicRange?.blacks ?? 0
        // The structure family's master (`EditRecipe.Monochrome`), not
        // Clarity's narrow-band structure: what a control point's Structure is.
        case .structure: adjustments.monochrome?.structure ?? 0
        case .fineStructure: adjustments.monochrome?.fineStructure ?? 0
        case .clarity: adjustments.clarity?.clarity ?? 0
        case .dehaze: adjustments.dehaze?.amount ?? 0
        case .dynamicBrightness: adjustments.adaptiveTone?.dynamicBrightness ?? 0
        case .amplifyWhites: adjustments.adaptiveTone?.amplifyWhites ?? 0
        case .amplifyBlacks: adjustments.adaptiveTone?.amplifyBlacks ?? 0
        case .softContrast: adjustments.adaptiveTone?.softContrast ?? 0
        case .structureShadows: adjustments.monochrome?.structureShadows ?? 0
        case .structureMidtones: adjustments.monochrome?.structureMidtones ?? 0
        case .structureHighlights: adjustments.monochrome?.structureHighlights ?? 0
        case .clarityStructure: adjustments.clarity?.structure ?? 0
        case .smoothing: adjustments.smoothing?.amount ?? 0
        }
    }

    public func set(_ value: Double, in adjustments: inout EditRecipe) {
        let value = min(max(value, range.lowerBound), range.upperBound)
        switch self {
        case .exposure, .contrast, .brightness, .saturation:
            var group = adjustments.exposure ?? .init()
            switch self {
            case .exposure: group.exposure = value
            case .contrast: group.contrast = value
            case .brightness: group.brightness = value
            default: group.saturation = value
            }
            adjustments.exposure = group
        case .highlights, .shadows, .whites, .blacks:
            var group = adjustments.highDynamicRange ?? .init()
            switch self {
            case .highlights: group.highlights = value
            case .shadows: group.shadows = value
            case .whites: group.whites = value
            default: group.blacks = value
            }
            adjustments.highDynamicRange = group
        case .clarity, .clarityStructure:
            var group = adjustments.clarity ?? .init()
            if self == .clarity { group.clarity = value } else { group.structure = value }
            adjustments.clarity = group
        case .structure, .fineStructure, .structureShadows, .structureMidtones, .structureHighlights:
            var group = adjustments.monochrome ?? .init()
            switch self {
            case .structure: group.structure = value
            case .fineStructure: group.fineStructure = value
            case .structureShadows: group.structureShadows = value
            case .structureMidtones: group.structureMidtones = value
            default: group.structureHighlights = value
            }
            adjustments.monochrome = group
        case .smoothing:
            var group = adjustments.smoothing ?? .init()
            group.amount = value
            adjustments.smoothing = group
        case .dehaze:
            var group = adjustments.dehaze ?? .init()
            group.amount = value
            adjustments.dehaze = group
        case .dynamicBrightness, .amplifyWhites, .amplifyBlacks, .softContrast:
            var group = adjustments.adaptiveTone ?? .init()
            switch self {
            case .dynamicBrightness: group.dynamicBrightness = value
            case .amplifyWhites: group.amplifyWhites = value
            case .amplifyBlacks: group.amplifyBlacks = value
            default: group.softContrast = value
            }
            adjustments.adaptiveTone = group
        }
    }
}

/// What the user changed about the list that is always shown: sliders kept
/// on the picture beyond the defaults, and defaults taken off it. One set
/// for every photo; a preference, never part of a recipe.
public struct LayerSliderPins: Sendable, Hashable, Codable {
    public var added: Set<LayerSlider> = []
    public var removed: Set<LayerSlider> = []

    public init() {}

    public func isPinned(_ slider: LayerSlider, monochrome: Bool) -> Bool {
        LayerSliderStack.pinned(pins: self, monochrome: monochrome).contains(slider)
    }

    public mutating func setPinned(_ pinned: Bool, _ slider: LayerSlider, monochrome: Bool) {
        let isDefault = LayerSliderStack.defaults(monochrome: monochrome).contains(slider)
        if pinned {
            removed.remove(slider)
            if !isDefault { added.insert(slider) }
        } else {
            added.remove(slider)
            if isDefault { removed.insert(slider) }
        }
    }
}

public enum LayerSliderStack {
    /// More rows than this cover too much of the picture; the rest are
    /// counted, and found in the panel.
    public static let cap = 8

    /// The rows every layer starts with: the dodge-and-burn four, the same
    /// on every file so the hand learns them, and a fifth by the kind of
    /// picture: structure where there is no colour, saturation where there is.
    public static func defaults(monochrome: Bool) -> [LayerSlider] {
        [.exposure, .contrast, .highlights, .shadows, monochrome ? .structure : .saturation]
    }

    /// The rows that are there whatever the layer holds: the defaults the
    /// user kept, in their order, then what they pinned.
    public static func pinned(pins: LayerSliderPins, monochrome: Bool) -> [LayerSlider] {
        let kept = defaults(monochrome: monochrome).filter { !pins.removed.contains($0) }
        let extra = LayerSlider.allCases.filter {
            pins.added.contains($0) && !kept.contains($0) && !(monochrome && $0.needsColor)
        }
        return kept + extra
    }

    public struct Rows: Sendable, Hashable {
        /// Top to bottom.
        public var sliders: [LayerSlider]
        /// Rows left out by the cap.
        public var overflow: Int
    }

    /// The rows for one layer.
    ///
    /// Pinned rows first and always. After them, in the sliders' own order,
    /// every other slider the layer has moved off neutral, so a value set in
    /// the panel shows up beside the selection, and every `sticky` one: a
    /// row that was showing when the layer was selected stays until it is
    /// selected again, so dragging one back through zero does not make it
    /// jump away under the pointer.
    public static func rows(adjustments: EditRecipe, monochrome: Bool, pins: LayerSliderPins = .init(),
                            sticky: Set<LayerSlider> = [], cap: Int = cap) -> Rows {
        let base = pinned(pins: pins, monochrome: monochrome)
        let extra = LayerSlider.allCases.filter { slider in
            guard !base.contains(slider), !(monochrome && slider.needsColor) else { return false }
            return sticky.contains(slider) || slider.value(in: adjustments) != 0
        }
        let all = base + extra
        let shown = Array(all.prefix(max(cap, 1)))
        return Rows(sliders: shown, overflow: all.count - shown.count)
    }

    /// The tools a layer carries that are not one number. Shown as chips, so
    /// the picture says the layer holds a curve without drawing one.
    public static func chips(adjustments: EditRecipe) -> [EditRecipe.Tool] {
        let order: [EditRecipe.Tool] = [.whiteBalance, .levels, .curves, .colorBalance, .colorEditor]
        let present = Set(adjustments.layerAdjustments.tools)
        return order.filter(present.contains)
    }
}

/// The stack's measures, shared by the view that draws it and the rule that
/// places it, so the placement never waits for a layout pass to learn a size.
public enum LayerSliderMetrics {
    // Compact since 2026-11-30 (the user: "more compact"): was 244 wide,
    // rows of 20 with 2 between, 8 around.
    public static let width: CGFloat = 196
    public static let rowHeight: CGFloat = 16
    public static let rowSpacing: CGFloat = 1
    public static let padding: CGFloat = 6
    /// The hairline above the opacity row, with its breathing room.
    public static let separator: CGFloat = 7

    /// `rows` sliders, a line of chips when the layer has any (or rows were
    /// left out), and the opacity row that is always last.
    public static func size(rows: Int, hasChips: Bool) -> CGSize {
        let lines = rows + (hasChips ? 1 : 0) + 1
        let height = 2 * padding + CGFloat(lines) * rowHeight + CGFloat(max(lines - 1, 0)) * rowSpacing + separator
        return CGSize(width: width, height: height)
    }
}

/// Where the stack goes: beside the selection, never on it if there is room.
public enum LayerSliderPlacement {
    /// Points whose bounding box, once mapped to the view, is the area the
    /// mask's own shape covers. Nil for a mask without geometry of its own
    /// (an AI mask, a range, everything): the stack then docks in a corner.
    public static func outline(of shape: EditRecipe.MaskShape, frame: CGSize) -> [NormalizedPoint]? {
        let long = max(frame.width, frame.height)
        guard frame.width > 0, frame.height > 0 else { return nil }
        func box(_ points: [NormalizedPoint], padX: Double = 0, padY: Double = 0) -> [NormalizedPoint]? {
            guard let minX = points.map(\.x).min(), let maxX = points.map(\.x).max(),
                  let minY = points.map(\.y).min(), let maxY = points.map(\.y).max() else { return nil }
            return [NormalizedPoint(x: minX - padX, y: minY - padY), NormalizedPoint(x: maxX + padX, y: minY - padY),
                    NormalizedPoint(x: maxX + padX, y: maxY + padY), NormalizedPoint(x: minX - padX, y: maxY + padY)]
        }
        switch shape {
        case .linear(let gradient):
            return [gradient.start, gradient.end]
        case .radial(let gradient):
            // The bounding box of a turned ellipse, in source pixels.
            let rx = gradient.radiusX * long, ry = gradient.radiusY * long
            let t = gradient.angle * .pi / 180
            let halfWidth = (rx * rx * cos(t) * cos(t) + ry * ry * sin(t) * sin(t)).squareRoot()
            let halfHeight = (rx * rx * sin(t) * sin(t) + ry * ry * cos(t) * cos(t)).squareRoot()
            return box([gradient.center], padX: halfWidth / frame.width, padY: halfHeight / frame.height)
        case .brush(let strokes):
            let painted = strokes.strokes.filter { !$0.isEraser && !$0.points.isEmpty }
            guard let widest = painted.map(\.radius).max() else { return nil }
            return box(painted.flatMap(\.points), padX: widest * long / frame.width, padY: widest * long / frame.height)
        case .select(let selection):
            return selection.include.isEmpty ? nil : box(selection.include)
        case .full, .subject, .people, .colorRange, .luminanceRange, .face:
            return nil
        }
    }

    /// The stack's origin (lower-left, in the space `bounds` is in, y up).
    ///
    /// Beside the selection, on the right if it fits, else the left, level
    /// with its middle; else above or below it. A selection that leaves no
    /// room on any side, is out of sight, or has no shape gets the stack in
    /// the upper right corner. `top` keeps it clear of the viewer's header.
    public static func origin(selection: CGRect?, size: CGSize, bounds: CGRect,
                              margin: CGFloat = 12, gap: CGFloat = 16, top: CGFloat = 56) -> CGPoint {
        let room = CGRect(x: bounds.minX + margin, y: bounds.minY + margin,
                          width: bounds.width - 2 * margin, height: bounds.height - margin - top)
        let docked = CGPoint(x: max(room.maxX - size.width, room.minX), y: max(room.maxY - size.height, room.minY))
        guard let selection, room.width >= size.width, room.height >= size.height else { return docked }
        let seen = selection.intersection(bounds)
        guard !seen.isNull, seen.width > 0 || seen.height > 0 else { return docked }

        func clamped(_ value: CGFloat, _ low: CGFloat, _ high: CGFloat) -> CGFloat { min(max(value, low), high) }
        let y = clamped(seen.midY - size.height / 2, room.minY, room.maxY - size.height)
        let x = clamped(seen.midX - size.width / 2, room.minX, room.maxX - size.width)
        if seen.maxX + gap + size.width <= room.maxX { return CGPoint(x: seen.maxX + gap, y: y) }
        if seen.minX - gap - size.width >= room.minX { return CGPoint(x: seen.minX - gap - size.width, y: y) }
        if seen.maxY + gap + size.height <= room.maxY { return CGPoint(x: x, y: seen.maxY + gap) }
        if seen.minY - gap - size.height >= room.minY { return CGPoint(x: x, y: seen.minY - gap - size.height) }
        return docked
    }
}
