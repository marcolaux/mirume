import Foundation
import MirumeCore
import simd

/// Why a profile has no analytic conversion, and therefore needs a `.cube`.
///
/// Two of the profiles the user shoots are here not because the work was skipped
/// but because the vendor has not published what the maths would need. Guessing
/// would produce a conversion that looks plausible and is wrong, which PLAN.md
/// forbids in as many words. A vendor LUT is the *better* answer for both anyway
/// — it carries the vendor's own display rendering.
public enum LogLUTRequirement: String, Sendable, Hashable, Codable {
    /// DJI publishes the D-Log curve and D-Gamut primaries, and has declined for
    /// years to publish either for D-Log M. They ship an official
    /// D-Log M → Rec.709 `.cube` instead, which is what this app asks for.
    case unpublishedCurve
    /// Apple Log 2 reuses the Apple Log curve but encodes against Apple Wide
    /// Gamut, whose primaries Apple's white paper states as a matrix into a
    /// space it does not fully pin down. Until that is resolved from Apple's own
    /// document, a LUT is the honest path.
    case unpublishedGamut
    /// `.userLUT` — the profile that *is* a LUT.
    case userSupplied
}

/// What we can do with a profile: convert it ourselves, or ask for a LUT.
public enum LogProfileSupport: Sendable, Equatable {
    case analytic(curve: LogCurve, gamut: ColorGamut)
    case requiresLUT(LogLUTRequirement)

    public var isAnalytic: Bool {
        if case .analytic = self { return true }
        return false
    }
}

public extension LogProfile {
    /// The curve and gamut this profile is made of.
    ///
    /// Both halves, always. A profile is a transfer curve *and* a source gamut,
    /// and applying one without the other is the single most common way to get
    /// log conversion wrong.
    var analyticSupport: LogProfileSupport {
        switch self {
        case .appleLog: return .analytic(curve: .appleLog, gamut: .rec2020)
        case .appleLog2: return .requiresLUT(.unpublishedGamut)
        case .sonySLog3: return .analytic(curve: .sonySLog3, gamut: .sGamut3)
        case .sonySLog3Cine: return .analytic(curve: .sonySLog3, gamut: .sGamut3Cine)
        case .sonySLog2: return .analytic(curve: .sonySLog2, gamut: .sGamut3)
        case .panasonicVLog: return .analytic(curve: .panasonicVLog, gamut: .vGamut)
        case .canonCLog3: return .analytic(curve: .canonCLog3, gamut: .cinemaGamut)
        case .djiDLog: return .analytic(curve: .djiDLog, gamut: .dGamut)
        case .djiDLogM: return .requiresLUT(.unpublishedCurve)
        case .nikonNLog: return .analytic(curve: .nikonNLog, gamut: .rec2020)
        case .fujiFLog2: return .analytic(curve: .fujiFLog2, gamut: .rec2020)
        case .userLUT: return .requiresLUT(.userSupplied)
        }
    }
}

/// The display-only conversion from a camera log signal to Rec.709.
///
/// **Display-only, per invariant 2.** Nothing here writes a file. The output is
/// a colour cube handed to the GPU between decode and display, exactly like the
/// Lumix View Assist the user already works with; the original bytes are never
/// read for anything but decoding and never written at all.
///
/// The chain, in order, and every step matters:
///
/// 1. **Curve** — normalised code value → scene-linear reflectance.
/// 2. **Gamut** — a 3×3 into Rec.709 primaries. Skipping this is what makes a
///    "nearly right" conversion that survives casual review: oversaturated and
///    hue-shifted, most visibly in skies and skin.
/// 3. **Rendering** — exposure trim and a highlight shoulder. A pure inverse
///    curve clips specular highlights hard and looks worse than the vendor LUT,
///    which bakes in a display rendering rather than a mathematical inverse.
/// 4. **OETF** — the BT.709 opto-electronic transfer function.
///
/// We present the result honestly as a *neutral technical conversion*, not as
/// the vendor look. A user who wants the vendor look drops the official `.cube`
/// into the LUT folder, which overrides this path for that profile.
///
/// ## Contract for the Core Image stage
///
/// `rec709Signal(fromCodeValues:)` takes **normalised code values**, not colour-
/// managed samples. The filter chain that applies the cube must therefore run
/// with colour management disabled (a `CIContext` whose working colour space is
/// null), or Core Image will have already applied the tagged transfer function
/// and the cube will be inverting a curve that is no longer there.
public struct LogToRec709: Sendable, Equatable {
    public let profile: LogProfile
    public let curve: LogCurve
    public let sourceGamut: ColorGamut
    public var rendering: DisplayRendering

    /// Presentation parameters — **ours, not the vendor's**.
    ///
    /// Deliberately separated from `LogCurve`, where every number is transcribed
    /// from a specification and may not be touched. These two may be tuned by
    /// eye, because they encode a choice about how to present the image rather
    /// than a claim about how the camera encoded it.
    public struct DisplayRendering: Sendable, Hashable {
        /// A linear exposure trim applied before the shoulder. 1.0 leaves an 18%
        /// grey card at 18% display-linear, which is where a neutral conversion
        /// puts it.
        public var exposureGain: Double
        /// Where the highlight shoulder begins, in display-linear. Below this the
        /// conversion is exactly linear; above it, everything up to infinity is
        /// rolled smoothly into the remaining headroom instead of clipping.
        ///
        /// **0.30, not 0.75.** The shoulder has slope 1 at the knee and an
        /// asymptote at 1.0, so the headroom `1 - shoulderStart` is also the
        /// distance over which the roll happens — the two cannot be tuned
        /// apart. A knee at 0.75 left 0.25 of headroom and used it up almost
        /// immediately: one stop over diffuse white already sat at 0.99, and
        /// everything brighter collapsed into the same flat patch. That is the
        /// "blown highlights, too much contrast" a V-Log clip showed against
        /// its own View Assist. Dropping the knee below diffuse white spreads
        /// the same roll over about four stops instead of one. Mid grey is
        /// still far below it and still untouched.
        public var shoulderStart: Double
        /// How far to pull the brightest parts of the frame toward their own
        /// luminance, at the very top of the range and tapering to nothing at
        /// the knee.
        ///
        /// A shoulder applied per channel compresses whichever channel is
        /// brightest and leaves the others alone, which *raises* saturation in
        /// exactly the highlights it is meant to be rescuing — a bright sky
        /// goes chalky and a skin highlight goes orange. Every vendor's View
        /// Assist desaturates the top end for this reason. 0 reproduces the
        /// older per-channel behaviour.
        public var highlightDesaturation: Double

        public init(
            exposureGain: Double = 1.0,
            shoulderStart: Double = 0.30,
            highlightDesaturation: Double = 0.35
        ) {
            self.exposureGain = exposureGain
            self.shoulderStart = shoulderStart
            self.highlightDesaturation = highlightDesaturation
        }

        /// The default: no trim, a shoulder from 0.30 and a gentle highlight
        /// desaturation. Mid grey is untouched, so an 18% card lands on
        /// Rec.709's own 0.18 — the property that makes this a technical
        /// conversion rather than a look.
        public static let neutral = DisplayRendering()

        /// The pre-2026 rendering, kept so a regression in the shoulder can be
        /// measured against what it replaced rather than argued about.
        public static let hardShoulder = DisplayRendering(
            shoulderStart: 0.75, highlightDesaturation: 0
        )
    }

    /// Fails for a profile whose maths the vendor has not published — check
    /// `profile.analyticSupport` for which LUT to ask the user for.
    public init?(profile: LogProfile, rendering: DisplayRendering = .neutral) {
        guard case let .analytic(curve, gamut) = profile.analyticSupport else { return nil }
        self.profile = profile
        self.curve = curve
        self.sourceGamut = gamut
        self.rendering = rendering
    }

    /// The cache token for anything rendered through this conversion.
    ///
    /// A corrected grid tile and the player must agree, so the thumbnail key
    /// carries this and changing a clip's profile invalidates its tiles.
    public var colorInterpretationID: ColorInterpretationID { .log(profile) }

    // MARK: - The conversion

    /// Normalised camera code values → Rec.709 signal, both `0...1`-ish.
    public func rec709Signal(fromCodeValues rgb: SIMD3<Double>) -> SIMD3<Double> {
        let sceneLinear = SIMD3(
            curve.sceneLinear(fromCodeValue: rgb.x),
            curve.sceneLinear(fromCodeValue: rgb.y),
            curve.sceneLinear(fromCodeValue: rgb.z)
        )

        // A wide-gamut source mapped into 709 puts saturated colours outside the
        // destination — negative channels are ordinary here, not an error, and
        // clamping is the last step before the shoulder rather than the first.
        let converted = sourceGamut.matrix(to: .rec709) * (sceneLinear * rendering.exposureGain)
        let clamped = SIMD3(max(converted.x, 0), max(converted.y, 0), max(converted.z, 0))

        // Desaturate *before* the shoulder, on the scene-linear values, so the
        // decision of how colourful a highlight is happens while the channels
        // still stand in their true ratio to one another.
        let graded = desaturatingHighlights(clamped)

        return SIMD3(
            Self.oetf709(shoulder(graded.x)),
            Self.oetf709(shoulder(graded.y)),
            Self.oetf709(shoulder(graded.z))
        )
    }

    /// Pulls the brightest parts of the frame toward their own luminance.
    ///
    /// The blend ramps from nothing at the knee to `highlightDesaturation` at
    /// twice the knee and holds there — smoothly, so a gradient running up into
    /// a highlight does not show a band where the desaturation started.
    /// Luminance is preserved exactly, so this changes only how colourful a
    /// highlight is and never how bright.
    func desaturatingHighlights(_ rgb: SIMD3<Double>) -> SIMD3<Double> {
        guard rendering.highlightDesaturation > 0 else { return rgb }
        // Rec.709 luma weights, matching the primaries everything is now in.
        let luma = 0.2126 * rgb.x + 0.7152 * rgb.y + 0.0722 * rgb.z
        let knee = rendering.shoulderStart
        guard luma > knee else { return rgb }
        let t = min((luma - knee) / max(knee, 1e-9), 1)
        // Smoothstep, for a first derivative of zero at both ends.
        let amount = rendering.highlightDesaturation * (t * t * (3 - 2 * t))
        return rgb + (SIMD3(repeating: luma) - rgb) * amount
    }

    /// An exponential rolloff that is exactly linear below the knee and
    /// asymptotic to 1.0 above it, with a continuous slope at the join — so a
    /// gradient through the shoulder has no visible kink, and no highlight,
    /// however bright, ever clips to a flat white patch.
    func shoulder(_ x: Double) -> Double {
        let knee = rendering.shoulderStart
        guard x > knee, knee < 1 else { return min(x, 1) }
        let headroom = 1 - knee
        return knee + headroom * (1 - exp(-(x - knee) / headroom))
    }

    /// ITU-R BT.709 OETF. The published constants, in the direction the standard
    /// publishes them: display-linear in, signal out.
    static func oetf709(_ x: Double) -> Double {
        if x < 0.018 { return 4.5 * x }
        return 1.099 * pow(x, 0.45) - 0.099
    }

    // MARK: - GPU form

    /// The conversion as a 3D lookup table, laid out for `CIColorCube`:
    /// `dimension³` RGBA float quadruples with red varying fastest, alpha 1.
    ///
    /// A cube rather than a per-pixel filter chain because it collapses the whole
    /// chain — three logs, a matrix, a shoulder and an OETF — into one texture
    /// fetch per pixel. That is what makes 4K log playback affordable, and it is
    /// evaluated once per profile rather than once per frame.
    ///
    /// **64 rather than the 33 vendors ship**, measured rather than assumed. The
    /// worst trilinear-interpolation error against the analytic maths lands at
    /// the shoulder knee — around code value 0.58 for S-Log3, where a cell spans
    /// a lot of scene linear — and it costs:
    ///
    /// | dimension | worst error | neutral drift | size |
    /// |---|---|---|---|
    /// | 17 | 0.116 | 0.068 | 76 KB |
    /// | 33 | 0.035 | 0.019 | 561 KB |
    /// | 64 | 0.011 | 0.006 | 4 MB |
    /// | 96 | 0.005 | 0.004 | 14 MB |
    ///
    /// 33 would be a visible 3.5% error in the upper mids; 64 is ~1%, under a
    /// code value at 8 bits, for four megabytes built once per profile. If the
    /// shoulder ever shows anyway, the fix is a Metal `CIKernel` evaluating the
    /// maths per pixel rather than a larger table.
    public func colorCubeData(dimension: Int = 64) -> Data {
        precondition(dimension >= 2, "a cube needs at least two samples per axis")
        var values = [Float]()
        values.reserveCapacity(dimension * dimension * dimension * 4)

        let step = 1.0 / Double(dimension - 1)
        for blue in 0..<dimension {
            for green in 0..<dimension {
                for red in 0..<dimension {
                    let signal = rec709Signal(fromCodeValues: SIMD3(
                        Double(red) * step,
                        Double(green) * step,
                        Double(blue) * step
                    ))
                    values.append(Float(min(max(signal.x, 0), 1)))
                    values.append(Float(min(max(signal.y, 0), 1)))
                    values.append(Float(min(max(signal.z, 0), 1)))
                    values.append(1)
                }
            }
        }

        return values.withUnsafeBufferPointer { Data(buffer: $0) }
    }
}
