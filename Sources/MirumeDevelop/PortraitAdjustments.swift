import Foundation
import MirumeCore

extension EditRecipe.Layer {
    /// A layer the Portrait tab made (named "Portrait · …", masked by one
    /// face part).
    public var isPortrait: Bool {
        guard name.hasPrefix("Portrait"), mask.components.count == 1 else { return false }
        if case .face = mask.components[0].shape { return true }
        return false
    }
}

/// What the sliders of one part mean as adjustments, and back.
///
/// The mappings (chosen for natural results, not for reach):
/// - Skin: Smoothing 0…100 → `smoothing.amount`; Texture 0…100 → `smoothing.texture`
///   (50 keeps the picture's own pores); Even Tone 0…100 → the skin tone's
///   uniformity, hue 1× / saturation 0.6× / lightness 0.4× the slider, since
///   hue is what a blotchy complexion needs and lightness is the one that
///   looks made-up first.
/// - Eyes: Brighten 0…100 → +0…1 EV; Whiten 0…100 → saturation −0…−60 and
///   brightness +0…+30.
/// - Irises: Enhance 0…100 → clarity +0…+50 and saturation +0…+40.
/// - Teeth: Whiten 0…100 → saturation −0…−60 and brightness +0…+25 (teeth
///   that are white-white look wrong, so the ceiling is modest).
/// - Lips: Saturation −100…100 → saturation, directly.
public struct PortraitAdjustments: Sendable, Equatable {
    public var values: [String: Double] = [:]

    public init() {}

    public subscript(_ key: String) -> Double {
        get { values[key] ?? 0 }
        set { values[key] = newValue }
    }

    public static let defaultTexture = 50.0

    /// Slider values from a layer's adjustments.
    public static func read(_ part: EditRecipe.FaceRegion.Part, from adjustments: EditRecipe?) -> PortraitAdjustments {
        var v = PortraitAdjustments()
        guard let a = adjustments else {
            v["texture"] = defaultTexture
            return v
        }
        switch part {
        case .skin:
            v["smoothing"] = a.smoothing?.amount ?? 0
            v["texture"] = a.smoothing?.texture ?? defaultTexture
            v["evenTone"] = a.colorEditor?.skinTone?.uniformityHue ?? 0
        case .eyes:
            v["brighten"] = (a.exposure?.exposure ?? 0) * 100
            v["whiten"] = -(a.exposure?.saturation ?? 0) / 0.6
        case .irises:
            v["enhance"] = (a.clarity?.clarity ?? 0) / 0.5
        case .teeth:
            v["whiten"] = -(a.exposure?.saturation ?? 0) / 0.6
        case .lips:
            v["saturation"] = a.exposure?.saturation ?? 0
        }
        return v
    }

    /// The adjustments for these slider values; an untouched part is empty.
    public func adjustments(for part: EditRecipe.FaceRegion.Part) -> EditRecipe {
        var a = EditRecipe()
        switch part {
        case .skin:
            if self["smoothing"] > 0 {
                a.smoothing = .init(amount: self["smoothing"], texture: self["texture"])
            }
            if self["evenTone"] > 0 {
                var editor = EditRecipe.ColorEditor()
                var tone = EditRecipe.ColorEditor.SkinTone()
                tone.uniformityHue = self["evenTone"]
                tone.uniformitySaturation = self["evenTone"] * 0.6
                tone.uniformityLightness = self["evenTone"] * 0.4
                editor.skinTone = tone
                a.colorEditor = editor
            }
        case .eyes:
            var e = EditRecipe.Exposure()
            e.exposure = self["brighten"] / 100
            e.saturation = -self["whiten"] * 0.6
            e.brightness = self["whiten"] * 0.3
            if e != EditRecipe.Exposure() { a.exposure = e }
        case .irises:
            if self["enhance"] > 0 {
                var c = EditRecipe.Clarity()
                c.clarity = self["enhance"] * 0.5
                a.clarity = c
                var e = EditRecipe.Exposure()
                e.saturation = self["enhance"] * 0.4
                a.exposure = e
            }
        case .teeth:
            if self["whiten"] > 0 {
                var e = EditRecipe.Exposure()
                e.saturation = -self["whiten"] * 0.6
                e.brightness = self["whiten"] * 0.25
                a.exposure = e
            }
        case .lips:
            if self["saturation"] != 0 {
                var e = EditRecipe.Exposure()
                e.saturation = self["saturation"]
                a.exposure = e
            }
        }
        return a
    }

    /// Whether the part does anything: Texture alone does not.
    public func isNeutral(for part: EditRecipe.FaceRegion.Part) -> Bool {
        adjustments(for: part).isIdentity && adjustments(for: part).smoothing == nil
    }
}

