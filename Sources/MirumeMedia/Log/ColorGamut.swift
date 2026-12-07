import Foundation
import simd

/// A CIE 1931 xy chromaticity.
public struct Chromaticity: Sendable, Hashable {
    public let x: Double
    public let y: Double

    public init(_ x: Double, _ y: Double) {
        self.x = x
        self.y = y
    }

    /// Tristimulus values for a unit-luminance colour of this chromaticity.
    var xyz: SIMD3<Double> { SIMD3(x / y, 1, (1 - x - y) / y) }

    /// CIE D65, as published by ITU-R BT.709 and BT.2020.
    ///
    /// **One white point for every space in this file**, deliberately. All seven
    /// camera gamuts here are D65; some vendors publish it to four decimals and
    /// some to five (0.31271, 0.32902 — the same illuminant, more digits). Mixing
    /// the two spellings between the source and destination of a conversion would
    /// leave a residual white shift and imply a chromatic adaptation that the
    /// footage does not need. Using one constant makes white → white exact, which
    /// is the property `ColorGamutTests` checks.
    public static let d65 = Chromaticity(0.3127, 0.3290)
}

/// The gamut half of a log profile: the primaries the camera encoded against.
///
/// Several of these have primaries outside the spectral locus — a negative `y`
/// on blue is normal and not a typo. They are imaginary primaries chosen so the
/// encoding covers real colours the camera can see; the maths handles them
/// exactly as it handles real ones.
public struct ColorGamut: Sendable, Hashable {
    public let red: Chromaticity
    public let green: Chromaticity
    public let blue: Chromaticity
    public let white: Chromaticity

    public init(red: Chromaticity, green: Chromaticity, blue: Chromaticity, white: Chromaticity = .d65) {
        self.red = red
        self.green = green
        self.blue = blue
        self.white = white
    }

    /// ITU-R BT.709 — the destination for every conversion this app performs.
    public static let rec709 = ColorGamut(
        red: Chromaticity(0.640, 0.330),
        green: Chromaticity(0.300, 0.600),
        blue: Chromaticity(0.150, 0.060)
    )

    /// ITU-R BT.2020. Also Nikon N-Gamut and Fujifilm F-Gamut, both of which are
    /// BT.2020 primaries under another name, and the gamut Apple Log encodes
    /// against.
    public static let rec2020 = ColorGamut(
        red: Chromaticity(0.708, 0.292),
        green: Chromaticity(0.170, 0.797),
        blue: Chromaticity(0.131, 0.046)
    )

    /// Sony S-Gamut3 — identical primaries to S-Gamut, which is the gamut S-Log2
    /// is paired with. Sony changed the curve between the two, not the primaries.
    public static let sGamut3 = ColorGamut(
        red: Chromaticity(0.730, 0.280),
        green: Chromaticity(0.140, 0.855),
        blue: Chromaticity(0.100, -0.050)
    )

    /// Sony S-Gamut3.Cine — the smaller, grading-friendly variant.
    public static let sGamut3Cine = ColorGamut(
        red: Chromaticity(0.766, 0.275),
        green: Chromaticity(0.225, 0.800),
        blue: Chromaticity(0.089, -0.087)
    )

    /// Panasonic V-Gamut.
    public static let vGamut = ColorGamut(
        red: Chromaticity(0.730, 0.280),
        green: Chromaticity(0.165, 0.840),
        blue: Chromaticity(0.100, -0.030)
    )

    /// Canon Cinema Gamut.
    public static let cinemaGamut = ColorGamut(
        red: Chromaticity(0.740, 0.270),
        green: Chromaticity(0.170, 1.140),
        blue: Chromaticity(0.080, -0.100)
    )

    /// DJI D-Gamut.
    public static let dGamut = ColorGamut(
        red: Chromaticity(0.710, 0.310),
        green: Chromaticity(0.210, 0.880),
        blue: Chromaticity(0.090, -0.080)
    )

    // MARK: - Matrices

    /// The normalised primary matrix: linear RGB in this gamut → CIE XYZ.
    ///
    /// Derived rather than transcribed. A 3×3 copied from a forum post is one
    /// typo away from a hue shift nobody can see the cause of, whereas the
    /// primaries are four short numbers that appear in the vendor's own spec and
    /// the derivation is the standard one — scale each primary so the three
    /// together reproduce the white point exactly.
    public var toXYZ: simd_double3x3 {
        let primaries = simd_double3x3(columns: (red.xyz, green.xyz, blue.xyz))
        let scale = primaries.inverse * white.xyz
        return primaries * simd_double3x3(diagonal: scale)
    }

    public var fromXYZ: simd_double3x3 { toXYZ.inverse }

    /// Linear RGB in this gamut → linear RGB in `other`.
    ///
    /// No chromatic adaptation: every gamut here shares `Chromaticity.d65`, so
    /// there is nothing to adapt between and inserting a Bradford matrix would
    /// only add error. Should a non-D65 space ever be added, this is the method
    /// that has to learn about it — the assumption is asserted in the tests.
    public func matrix(to other: ColorGamut) -> simd_double3x3 {
        other.fromXYZ * toXYZ
    }
}
