import Testing
import Foundation
import simd
import MirumeCore
@testable import MirumeMedia

/// The published anchor points for one curve: the code values a vendor's own
/// specification produces for scene black, an 18% grey card, and 100% diffuse
/// white.
///
/// These are the numbers PLAN.md requires this feature to be verified against,
/// and they are deliberately **not** derived from our own implementation — they
/// are the reference values published for each of these transforms by
/// `colour-science`, which cites the vendor document named on each `LogCurve`
/// case. A constant mistyped into `LogCurve` fails here rather than shipping as
/// colour that is subtly, unfalsifiably wrong.
fileprivate struct Anchors: Sendable {
    let curve: LogCurve
    let black: Double
    let grey: Double
    let white: Double
}

fileprivate let anchors: [Anchors] = [
    Anchors(curve: .appleLog, black: 0.150476452300913, grey: 0.488272458526868, white: 0.694552983055191),
    Anchors(curve: .sonySLog2, black: 0.088251291513446, grey: 0.339532524633774, white: 0.585091059564112),
    Anchors(curve: .sonySLog3, black: 0.092864125122190, grey: 0.410557184750733, white: 0.596027343690123),
    Anchors(curve: .panasonicVLog, black: 0.125000000000000, grey: 0.423311448760136, white: 0.599117700158146),
    Anchors(curve: .canonCLog3, black: 0.125122189869013, grey: 0.343389369388687, white: 0.580277796238604),
    Anchors(curve: .djiDLog, black: 0.092900000000000, grey: 0.398764556189331, white: 0.584555000000000),
    Anchors(curve: .nikonNLog, black: 0.124372627896372, grey: 0.363667770117139, white: 0.605083088954056),
    Anchors(curve: .fujiFLog2, black: 0.092864000000000, grey: 0.391007241891230, white: 0.568219370444443),
]

@Suite("Log curves — vendor anchor points")
struct LogCurveTests {
    @Test("Every curve reproduces its published code values for black, 18% grey and 90% white",
          arguments: anchors)
    fileprivate func anchorPoints(_ a: Anchors) {
        #expect(abs(a.curve.codeValue(fromSceneLinear: 0.0) - a.black) < 1e-9)
        #expect(abs(a.curve.codeValue(fromSceneLinear: 0.18) - a.grey) < 1e-9)
        #expect(abs(a.curve.codeValue(fromSceneLinear: 1.0) - a.white) < 1e-9)
    }

    @Test("Decoding the published code values returns the scene-linear values they encode",
          arguments: anchors)
    fileprivate func anchorPointsDecode(_ a: Anchors) {
        #expect(abs(a.curve.sceneLinear(fromCodeValue: a.black) - 0.0) < 1e-9)
        #expect(abs(a.curve.sceneLinear(fromCodeValue: a.grey) - 0.18) < 1e-9)
        #expect(abs(a.curve.sceneLinear(fromCodeValue: a.white) - 1.0) < 1e-9)
    }

    @Test("Decode inverts encode across the whole range, including the segment joins",
          arguments: LogCurve.allCases)
    func roundTrip(_ curve: LogCurve) {
        // V-Log is the one curve that cannot round-trip to full precision, and
        // the reason is in Panasonic's spec rather than in ours: the published
        // linear-domain breakpoint (0.01) and encoded-domain breakpoint (0.181)
        // are not each other's image — encoding 0.01 gives 0.180982 — so a sliver
        // just under the join decodes down the wrong branch. It is 5.6×10⁻⁸ of
        // reflectance in near-black, which is well under a 10-bit code, and it is
        // theirs to fix, not ours to paper over.
        let tolerance = curve == .panasonicVLog ? 1e-7 : 1e-9

        // Deliberately includes negative reflectance: log formats carry values
        // below scene black, and that is where the piecewise joins live.
        for linear in stride(from: -0.05, through: 8.0, by: 0.01) {
            let code = curve.codeValue(fromSceneLinear: linear)
            let back = curve.sceneLinear(fromCodeValue: code)
            #expect(abs(back - linear) < tolerance, "\(curve) round trip failed at \(linear)")
        }
    }

    @Test("Every curve is monotonic — more light is never a lower code value",
          arguments: LogCurve.allCases)
    func monotonic(_ curve: LogCurve) {
        var previous = -Double.infinity
        for linear in stride(from: 0.0, through: 8.0, by: 0.005) {
            let code = curve.codeValue(fromSceneLinear: linear)
            #expect(code > previous, "\(curve) is not increasing at \(linear)")
            previous = code
        }
    }

    @Test("Black sits above zero, where the vendors put it to leave room for noise",
          arguments: anchors)
    fileprivate func blackIsLifted(_ a: Anchors) {
        #expect(a.curve.codeValueAtBlack > 0.08)
        #expect(a.curve.codeValueAtBlack < 0.16)
    }

    @Test("18% grey lands on the 10-bit code value the vendor tables quote")
    func documentedCodeValues() {
        // The numbers a colourist reads off a waveform: S-Log3 420, V-Log 433,
        // S-Log2 347, F-Log2 400.
        func code(_ curve: LogCurve) -> Int { Int((curve.codeValue(fromSceneLinear: 0.18) * 1023).rounded()) }
        #expect(code(.sonySLog3) == 420)
        #expect(code(.panasonicVLog) == 433)
        #expect(code(.sonySLog2) == 347)
        #expect(code(.fujiFLog2) == 400)
    }

    @Test("Bit depth changes the legal-range curves and leaves the full-range ones alone")
    func bitDepth() {
        // S-Log2 is published full-range and stored legal, so the offset moves
        // with the depth; S-Log3 is published against 10-bit codes whatever the
        // file holds. Getting these the wrong way round lifts blacks by a hair.
        #expect(abs(LogCurve.sonySLog2.codeValue(fromSceneLinear: 0.18, bitDepth: 12) - 0.339283782857486) < 1e-9)
        #expect(abs(LogCurve.sonySLog3.codeValue(fromSceneLinear: 0.18, bitDepth: 12) - 0.410557184750733) < 1e-9)

        let twelveBit = LogCurve.sonySLog2.codeValue(fromSceneLinear: 0.18, bitDepth: 12)
        let tenBit = LogCurve.sonySLog2.codeValue(fromSceneLinear: 0.18, bitDepth: 10)
        #expect(abs(LogCurve.sonySLog2.sceneLinear(fromCodeValue: twelveBit, bitDepth: 12) - 0.18) < 1e-9)
        #expect(twelveBit != tenBit)
    }
}

@Suite("Colour gamuts")
struct ColorGamutTests {
    @Test("Rec.709's derived matrix matches the published one")
    func rec709Matrix() {
        // The sRGB/Rec.709 RGB→XYZ matrix is about the most widely published 3×3
        // in the field; if the derivation is wrong, it is wrong here first.
        let m = ColorGamut.rec709.toXYZ
        let expected = [
            [0.4124, 0.3576, 0.1805],
            [0.2126, 0.7152, 0.0722],
            [0.0193, 0.1192, 0.9505],
        ]
        for row in 0..<3 {
            for column in 0..<3 {
                #expect(abs(m[column][row] - expected[row][column]) < 1e-3)
            }
        }
    }

    @Test("Rec.2020's derived matrix matches the published one")
    func rec2020Matrix() {
        let m = ColorGamut.rec2020.toXYZ
        let expected = [
            [0.636958, 0.144617, 0.168881],
            [0.262700, 0.677998, 0.059302],
            [0.000000, 0.028073, 1.060985],
        ]
        for row in 0..<3 {
            for column in 0..<3 {
                #expect(abs(m[column][row] - expected[row][column]) < 1e-4)
            }
        }
    }

    @Test("Every gamut maps its own white to Rec.709 white exactly", arguments: allGamuts)
    func whiteStaysWhite(_ gamut: ColorGamut) {
        // The property that makes chromatic adaptation unnecessary. If a
        // non-D65 gamut is ever added, this is the test that fails.
        let white = gamut.matrix(to: .rec709) * SIMD3<Double>(1, 1, 1)
        #expect(abs(white.x - 1) < 1e-12)
        #expect(abs(white.y - 1) < 1e-12)
        #expect(abs(white.z - 1) < 1e-12)
    }

    @Test("Every gamut in the set is D65, which is why no adaptation is applied",
          arguments: allGamuts)
    func sharedWhitePoint(_ gamut: ColorGamut) {
        #expect(gamut.white == Chromaticity.d65)
    }

    @Test("Converting a gamut to itself is the identity", arguments: allGamuts)
    func identity(_ gamut: ColorGamut) {
        let m = gamut.matrix(to: gamut)
        for column in 0..<3 {
            for row in 0..<3 {
                #expect(abs(m[column][row] - (column == row ? 1 : 0)) < 1e-12)
            }
        }
    }

    @Test("A wide gamut converted to 709 is more saturated than 709's own primaries")
    func wideGamutSaturates() {
        // Pure red in S-Gamut3 sits outside Rec.709, so it must land outside the
        // 709 cube — a negative green or blue. A conversion that came back inside
        // the cube would mean the matrix had quietly become an identity, which is
        // exactly the bug that makes footage look "nearly right".
        let red = ColorGamut.sGamut3.matrix(to: .rec709) * SIMD3<Double>(1, 0, 0)
        #expect(red.x > 1)
        #expect(red.y < 0)
    }
}

fileprivate let allGamuts: [ColorGamut] = [
    .rec709, .rec2020, .sGamut3, .sGamut3Cine, .vGamut, .cinemaGamut, .dGamut,
]

@Suite("Log → Rec.709 conversion")
struct LogToRec709Tests {
    private static let analyticProfiles = LogProfile.allCases.filter { $0.analyticSupport.isAnalytic }

    @Test("Every profile the user shoots either converts analytically or names the LUT it needs")
    func everyProfileIsAccountedFor() {
        for profile in LogProfile.allCases {
            switch profile.analyticSupport {
            case .analytic:
                #expect(LogToRec709(profile: profile) != nil)
            case .requiresLUT:
                // Not a gap in the work: the vendor has not published the maths,
                // and inventing it is the one thing PLAN.md rules out.
                #expect(LogToRec709(profile: profile) == nil)
            }
        }
    }

    @Test("The two profiles without published maths are the two we expect")
    func lutRequirements() {
        #expect(LogProfile.djiDLogM.analyticSupport == .requiresLUT(.unpublishedCurve))
        #expect(LogProfile.appleLog2.analyticSupport == .requiresLUT(.unpublishedGamut))
        #expect(LogProfile.userLUT.analyticSupport == .requiresLUT(.userSupplied))
    }

    @Test("An 18% grey card lands on Rec.709 mid grey", arguments: analyticProfiles)
    func midGreyIsNeutral(_ profile: LogProfile) throws {
        // The end-to-end statement of "neutral technical conversion": curve,
        // matrix, shoulder and OETF all applied, an 18% card comes out where
        // Rec.709 puts an 18% card — about 41 IRE on a waveform. Compared against
        // the OETF of 0.18 rather than a literal, so this test is about the chain
        // reaching mid grey unchanged; `oetf709` is pinned separately below.
        let conversion = try #require(LogToRec709(profile: profile))
        let code = conversion.curve.codeValue(fromSceneLinear: 0.18)
        let signal = conversion.rec709Signal(fromCodeValues: SIMD3(repeating: code))

        #expect(abs(signal.x - LogToRec709.oetf709(0.18)) < 1e-9)
        #expect(abs(signal.x - 0.409) < 0.001)
        #expect(abs(signal.y - signal.x) < 1e-12)
        #expect(abs(signal.z - signal.x) < 1e-12)
    }

    @Test("Neutral in stays neutral out — no cast from the gamut matrix",
          arguments: analyticProfiles)
    func neutralsStayNeutral(_ profile: LogProfile) throws {
        let conversion = try #require(LogToRec709(profile: profile))
        for linear in [0.0, 0.05, 0.18, 0.5, 1.0, 4.0] {
            let code = conversion.curve.codeValue(fromSceneLinear: linear)
            let signal = conversion.rec709Signal(fromCodeValues: SIMD3(repeating: code))
            #expect(abs(signal.x - signal.y) < 1e-12)
            #expect(abs(signal.y - signal.z) < 1e-12)
        }
    }

    @Test("Scene black comes out at signal black", arguments: analyticProfiles)
    func blackStaysBlack(_ profile: LogProfile) throws {
        let conversion = try #require(LogToRec709(profile: profile))
        let signal = conversion.rec709Signal(fromCodeValues: SIMD3(repeating: conversion.curve.codeValueAtBlack))
        #expect(signal.x < 1e-9)
    }

    @Test("Diffuse white keeps headroom above it instead of clipping",
          arguments: analyticProfiles)
    func highlightsRollOff(_ profile: LogProfile) throws {
        let conversion = try #require(LogToRec709(profile: profile))

        // 100% diffuse white lands high but well short of the ceiling — a pure
        // inverse curve would put it at 1.0 and throw away everything above it,
        // which is precisely the failure that makes an analytic conversion look
        // worse than the vendor LUT. Around 86% is where a vendor View Assist
        // puts diffuse white too, and it is what leaves room for the speculars.
        let white = conversion.rec709Signal(
            fromCodeValues: SIMD3(repeating: conversion.curve.codeValue(fromSceneLinear: 1.0))
        ).x
        #expect(white > 0.8)
        #expect(white < 0.92)

        func signal(atStopsOverWhite stops: Double) -> Double {
            let code = conversion.curve.codeValue(fromSceneLinear: pow(2, stops))
            return conversion.rec709Signal(fromCodeValues: SIMD3(repeating: code)).x
        }

        // The specular range stays separable rather than collapsing into one
        // flat patch.
        #expect(signal(atStopsOverWhite: 1) > white)
        #expect(signal(atStopsOverWhite: 2) > signal(atStopsOverWhite: 1))
        #expect(signal(atStopsOverWhite: 3) > signal(atStopsOverWhite: 2))
        #expect(signal(atStopsOverWhite: 3) <= 1.0)

        // The regression this pins. With the old knee at 0.75 one stop over
        // diffuse white already read 0.99 and everything brighter was the same
        // flat white — the "highlights are blown, contrast too strong" a V-Log
        // clip showed next to its own View Assist. Three stops of separation
        // above white is the thing that must not come back.
        #expect(signal(atStopsOverWhite: 1) < 0.97)
        let separation = signal(atStopsOverWhite: 3) - signal(atStopsOverWhite: 1)
        #expect(separation > 0.02, "speculars must not collapse into one value")
    }

    /// A per-channel shoulder compresses the brightest channel and leaves the
    /// others alone, which makes a highlight *more* colourful the closer it gets
    /// to clipping. This is the correction for that.
    @Test("Highlights lose saturation rather than gaining it")
    func highlightsDesaturate() throws {
        let conversion = try #require(LogToRec709(profile: .panasonicVLog))
        var hard = conversion
        hard.rendering = .hardShoulder

        // A bright, strongly coloured highlight: three stops over white in red,
        // ordinary elsewhere.
        let linear = SIMD3(8.0, 1.0, 1.0)

        func saturation(_ conversion: LogToRec709) -> Double {
            let code = SIMD3(
                conversion.curve.codeValue(fromSceneLinear: linear.x),
                conversion.curve.codeValue(fromSceneLinear: linear.y),
                conversion.curve.codeValue(fromSceneLinear: linear.z)
            )
            let signal = conversion.rec709Signal(fromCodeValues: code)
            let high = max(signal.x, max(signal.y, signal.z))
            let low = min(signal.x, min(signal.y, signal.z))
            return high > 0 ? (high - low) / high : 0
        }

        #expect(saturation(conversion) < saturation(hard))
    }

    @Test("Desaturating a highlight changes its colour, never its luminance")
    func desaturationPreservesLuminance() throws {
        let conversion = try #require(LogToRec709(profile: .panasonicVLog))
        let rgb = SIMD3(2.4, 0.9, 0.4)
        let graded = conversion.desaturatingHighlights(rgb)

        func luma(_ v: SIMD3<Double>) -> Double { 0.2126 * v.x + 0.7152 * v.y + 0.0722 * v.z }
        #expect(abs(luma(graded) - luma(rgb)) < 1e-12)

        // And it leaves everything at or below the knee entirely alone, so mid
        // grey and the shadows are untouched by it.
        let mid = SIMD3(repeating: 0.18)
        #expect(conversion.desaturatingHighlights(mid) == mid)
    }

    @Test("The shoulder is linear below the knee and continuous through it")
    func shoulderShape() throws {
        let conversion = try #require(LogToRec709(profile: .sonySLog3))
        let knee = conversion.rendering.shoulderStart

        #expect(abs(conversion.shoulder(0.18) - 0.18) < 1e-12)
        #expect(abs(conversion.shoulder(knee) - knee) < 1e-12)

        // No kink at the join: the slope either side matches to within the step.
        let epsilon = 1e-6
        let below = (conversion.shoulder(knee) - conversion.shoulder(knee - epsilon)) / epsilon
        let above = (conversion.shoulder(knee + epsilon) - conversion.shoulder(knee)) / epsilon
        #expect(abs(below - above) < 1e-3)

        // Asymptotic to 1.0 and never past it, but it gets there slowly: at
        // twice diffuse white there is still real headroom left, which is what
        // keeps speculars apart. A thousand times over, the exponential is
        // smaller than a double can hold and the signal sits at legal peak
        // white, which is where a display signal belongs.
        #expect(conversion.shoulder(2) < 0.96)
        #expect(conversion.shoulder(2) > 0.9)
        #expect(conversion.shoulder(4) > conversion.shoulder(2))
        #expect(conversion.shoulder(1000) <= 1.0)
    }

    @Test("The BT.709 OETF matches the standard's own points")
    func oetf() {
        #expect(LogToRec709.oetf709(0) == 0)
        #expect(abs(LogToRec709.oetf709(1) - 1) < 1e-12)
        // The toe is exactly linear at 4.5×, and mid grey sits at ~41 IRE.
        #expect(abs(LogToRec709.oetf709(0.01) - 0.045) < 1e-12)
        #expect(abs(LogToRec709.oetf709(0.18) - 0.409) < 1e-4)
    }

    @Test("A profile's cache token names it, so changing the profile invalidates its tiles",
          arguments: analyticProfiles)
    func cacheToken(_ profile: LogProfile) throws {
        let conversion = try #require(LogToRec709(profile: profile))
        #expect(conversion.colorInterpretationID == .log(profile))
        #expect(conversion.colorInterpretationID != .none)
        #expect(conversion.colorInterpretationID.isCorrected)
    }

    @Test("S-Gamut3 and S-Gamut3.Cine are genuinely different conversions")
    func gamutVariantsDiffer() throws {
        // Same curve, different primaries. If these agreed, the matrix would not
        // be being applied — the failure this whole file exists to catch.
        let gamut3 = try #require(LogToRec709(profile: .sonySLog3))
        let cine = try #require(LogToRec709(profile: .sonySLog3Cine))
        let code = SIMD3<Double>(0.6, 0.45, 0.3)
        #expect(gamut3.rec709Signal(fromCodeValues: code) != cine.rec709Signal(fromCodeValues: code))
    }
}

@Suite("Colour cube")
struct ColorCubeTests {
    @Test("The cube is laid out the way CIColorCube reads it")
    func layout() throws {
        let conversion = try #require(LogToRec709(profile: .panasonicVLog))
        let dimension = 9
        let data = conversion.colorCubeData(dimension: dimension)

        let count = dimension * dimension * dimension * 4
        #expect(data.count == count * MemoryLayout<Float>.size)

        let floats = data.withUnsafeBytes { Array($0.bindMemory(to: Float.self)) }
        #expect(floats.count == count)
        #expect(floats.allSatisfy { $0.isFinite && $0 >= 0 && $0 <= 1 })

        // Alpha is 1 throughout: Core Image expects premultiplied entries and
        // this conversion never touches opacity.
        for index in stride(from: 3, to: count, by: 4) {
            #expect(floats[index] == 1)
        }

        // Red varies fastest. Entry 1 is (1 step of red, 0, 0); the entry
        // `dimension` along is (0, 1 step of green, 0). Reading those two the
        // wrong way round swaps the red and green axes of the whole image.
        let step = 1.0 / Double(dimension - 1)
        let redward = conversion.rec709Signal(fromCodeValues: SIMD3(step, 0, 0))
        #expect(abs(Double(floats[4]) - redward.x) < 1e-6)
        #expect(abs(Double(floats[5]) - redward.y) < 1e-6)

        let greenward = conversion.rec709Signal(fromCodeValues: SIMD3(0, step, 0))
        let greenEntry = dimension * 4
        #expect(abs(Double(floats[greenEntry]) - greenward.x) < 1e-6)
        #expect(abs(Double(floats[greenEntry + 1]) - greenward.y) < 1e-6)
    }

    @Test("The default cube is 64³ — measured against the shoulder, not inherited from vendors")
    func defaultDimension() throws {
        let conversion = try #require(LogToRec709(profile: .appleLog))
        let data = conversion.colorCubeData()
        #expect(data.count == 64 * 64 * 64 * 4 * MemoryLayout<Float>.size)
    }
}
