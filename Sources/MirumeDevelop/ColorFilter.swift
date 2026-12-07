import Foundation
import MirumeCore

/// The coloured glass in front of a black-and-white film: a hue that comes
/// out lighter while its opposite comes out darker. Nothing of its own in a
/// recipe: a filter is a setting of the Black & White tool's six colour
/// sensitivities, which stay editable afterwards.
public enum ColorFilter: String, Sendable, CaseIterable {
    case neutral, red, orange, yellow, green, blue

    /// The filter's hue on the colour wheel of the six sensitivities
    /// (red 0°, yellow 60°, green 120°, cyan 180°, blue 240°, magenta 300°).
    public var hue: Double? {
        switch self {
        case .neutral: nil
        case .red: 0
        case .orange: 30
        case .yellow: 60
        case .green: 120
        case .blue: 240
        }
    }

    /// The six sensitivities for a filter of `hue` at `strength` (0…100):
    /// each colour by the cosine of its distance from the filter's hue, so
    /// the filter's own colour gains `strength`, the opposite loses it, and
    /// the ones at right angles stay.
    public static func sensitivities(hue: Double, strength: Double) -> [Double] {
        let s = min(max(strength, 0), 100)
        return stride(from: 0.0, to: 360, by: 60).map { colour in
            (s * cos((colour - hue) * .pi / 180)).rounded()
        }
    }

    /// `mix` with this filter's sensitivities and Black & White turned on;
    /// its split toning is kept.
    public func applied(to mix: EditRecipe.BlackAndWhite, strength: Double = ColorFilter.defaultStrength) -> EditRecipe.BlackAndWhite {
        var next = mix
        next.isEnabled = true
        let values = hue.map { Self.sensitivities(hue: $0, strength: strength) } ?? [0, 0, 0, 0, 0, 0]
        next.red = values[0]; next.yellow = values[1]; next.green = values[2]
        next.cyan = values[3]; next.blue = values[4]; next.magenta = values[5]
        return next
    }

    /// Whether `mix` is this filter as `applied` would set it.
    public func matches(_ mix: EditRecipe.BlackAndWhite, strength: Double = ColorFilter.defaultStrength) -> Bool {
        let set = applied(to: mix, strength: strength)
        return mix.isEnabled && [mix.red, mix.yellow, mix.green, mix.cyan, mix.blue, mix.magenta]
            == [set.red, set.yellow, set.green, set.cyan, set.blue, set.magenta]
    }

    /// Half the sensitivities' range. At 100 the mixer takes a saturated
    /// colour of the filter's own hue far past white (a red patch of grey
    /// 122 to 308); at 50 a red filter takes red from 122 to 195, cyan from
    /// 177 to 111 and blue from 87 to 68, with neutral greys where they
    /// were. Silver Efex's red filter at its 100 is stronger in the darks
    /// (cyan and blue to black); the sliders are there to go further.
    public static let defaultStrength = 50.0
}
