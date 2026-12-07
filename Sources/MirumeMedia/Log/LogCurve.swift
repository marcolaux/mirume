import Foundation

/// The transfer-curve half of a log profile: camera code values in, scene-linear
/// reflectance out.
///
/// ⚠ **Every constant in this file is transcribed from the vendor's published
/// specification and must not be adjusted by eye.** A plausible-but-wrong
/// constant produces colour that is subtly off in a way casual review does not
/// catch, which is the worst failure mode available to this feature. Each case
/// names its source, and `LogCurveTests` pins all eight curves to independently
/// published reference values at 0.0, 0.18 and 1.0 — the documented anchors for
/// black, an 18% grey card and 100% diffuse white.
///
/// A curve is only half a profile. The other half is the source gamut
/// (`ColorGamut`), and inverting the curve without applying the gamut matrix
/// yields oversaturated, hue-shifted images that look *nearly* right. See
/// `LogToRec709`, which is the only thing that should apply either of them.
public enum LogCurve: String, Sendable, Hashable, CaseIterable, Codable {
    /// Apple Inc. (2023), *Apple Log Profile White Paper*; ACES
    /// `IDT.Apple.AppleLog_BT2020.ctl`. Shared with Apple Log 2, whose white
    /// paper changed the gamut and left the curve alone.
    case appleLog
    /// Sony Corporation (2012), *S-Log2 Technical Paper* — the S-Log curve
    /// applied to a 155/219-scaled input.
    case sonySLog2
    /// Sony Corporation, *Technical Summary for S-Gamut3.Cine/S-Log3 and
    /// S-Gamut3/S-Log3*.
    case sonySLog3
    /// Panasonic (2014), *VARICAM V-Log/V-Gamut*.
    case panasonicVLog
    /// Canon (2016), *Input Transform Version 201612 for EOS C300 Mark II* —
    /// the Canon Log 3 v1 transform.
    case canonCLog3
    /// DJI (2017), *White Paper on D-Log and D-Gamut of DJI Cinema Color System*.
    case djiDLog
    /// Nikon (2018), *N-Log Specification Document, Version 1.0.0*.
    case nikonNLog
    /// Fujifilm (2022), *F-Log2 Data Sheet Ver.1.0*.
    case fujiFLog2

    // MARK: - Decode

    /// Scene-linear reflectance from a **normalised code value** — the stored
    /// code divided by `2ⁿ − 1`, not a display-referred sample.
    ///
    /// The output is reflection-referred: `0.18` is an 18% grey card and `1.0`
    /// is 100% diffuse white. Values above 1.0 are specular highlights and are
    /// entirely normal in log footage; nothing is clamped here, because clamping
    /// belongs to the display stage where the shoulder can roll them off.
    ///
    /// Which of those two domains a given number is in is exactly what the
    /// vendor specs disagree about — some publish full-range curves, some legal,
    /// some define their input relative to diffuse white rather than to a grey
    /// card. Those conversions are folded in here, per curve, so that callers
    /// only ever deal in normalised code values.
    public func sceneLinear(fromCodeValue v: Double, bitDepth: Int = 10) -> Double {
        switch self {
        case .appleLog:
            // P(R) is a log curve continued below R_t by a parabola, which is
            // what lets it carry the negative signal values that hold the noise
            // floor. Inverting it therefore has three branches, not two.
            let k = AppleLog.self
            let pt = k.sigma * (k.rT - k.r0) * (k.rT - k.r0)
            if v >= pt { return exp2((v - k.delta) / k.gamma) - k.beta }
            if v >= 0 { return (v / k.sigma).squareRoot() + k.r0 }
            return k.r0

        case .sonySLog2:
            let full = Self.legalToFull(v, bitDepth: bitDepth)
            return Self.sLogSceneLinear(full) * 219 / 155

        case .sonySLog3:
            // Published against 10-bit code values regardless of the bit depth
            // the file is actually stored at, so `v * 1023` is the spec's own
            // formulation rather than an assumption about the source.
            let code = v * 1023
            if code >= 171.2102946929 {
                return pow(10, (code - 420) / 261.5) * (0.18 + 0.01) - 0.01
            }
            return (code - 95) * 0.01125 / (171.2102946929 - 95)

        case .panasonicVLog:
            if v < VLog.cut2 { return (v - 0.125) / 5.6 }
            return pow(10, (v - VLog.d) / VLog.c) - VLog.b

        case .canonCLog3:
            let full = Self.legalToFull(v, bitDepth: bitDepth)
            let linear: Double
            if full < CLog3.lowerBreak {
                linear = -(pow(10, (CLog3.negativeOffset - full) / CLog3.scale) - 1) / CLog3.slope
            } else if full <= CLog3.upperBreak {
                linear = (full - CLog3.linearOffset) / CLog3.linearSlope
            } else {
                linear = (pow(10, (full - CLog3.positiveOffset) / CLog3.scale) - 1) / CLog3.slope
            }
            // Canon defines the curve's input relative to 100% diffuse white;
            // everything downstream of us is relative to an 18% grey card.
            return linear * 0.9

        case .djiDLog:
            // DJI's white paper publishes the decode side with its constants
            // rounded to six digits (3.89616 and 2.27752, for 1/0.256663 and
            // 0.584555/0.256663) and its breakpoint rounded to 0.14. Taken
            // literally that is not quite the inverse of DJI's own encode — it
            // drifts by 1.6×10⁻⁶ eight stops over grey. We invert the published
            // encode exactly instead: the same curve, without the rounding.
            let breakpoint = 6.025 * 0.0078 + 0.0929
            if v <= breakpoint { return (v - 0.0929) / 6.025 }
            return (pow(10, (v - 0.584555) / 0.256663) - 0.0108) / 0.9892

        case .nikonNLog:
            if v < NLog.cut2 {
                let root = v / NLog.a
                return root * root * root - NLog.b
            }
            return exp((v - NLog.d) / NLog.c)

        case .fujiFLog2:
            if v < FLog2.cut2 { return (v - FLog2.f) / FLog2.e }
            return pow(10, (v - FLog2.d) / FLog2.c) / FLog2.a - FLog2.b / FLog2.a
        }
    }

    // MARK: - Encode

    /// The inverse: a normalised code value from scene-linear reflectance.
    ///
    /// Nothing in the display path needs this — it exists so the tests can pin
    /// each curve to the vendor's published anchor points in the direction the
    /// vendor published them, and so a round-trip is checkable.
    public func codeValue(fromSceneLinear l: Double, bitDepth: Int = 10) -> Double {
        switch self {
        case .appleLog:
            let k = AppleLog.self
            if l >= k.rT { return k.gamma * log2(l + k.beta) + k.delta }
            if l >= k.r0 { return k.sigma * (l - k.r0) * (l - k.r0) }
            return 0

        case .sonySLog2:
            return Self.fullToLegal(Self.sLogCodeValue(l * 155 / 219), bitDepth: bitDepth)

        case .sonySLog3:
            if l >= 0.01125 {
                return (420 + log10((l + 0.01) / (0.18 + 0.01)) * 261.5) / 1023
            }
            return (l * (171.2102946929 - 95) / 0.01125 + 95) / 1023

        case .panasonicVLog:
            if l < VLog.cut1 { return 5.6 * l + 0.125 }
            return VLog.c * log10(l + VLog.b) + VLog.d

        case .canonCLog3:
            let x = l / 0.9
            let full: Double
            if x < -0.014 {
                full = -CLog3.scale * log10(-x * CLog3.slope + 1) + CLog3.negativeOffset
            } else if x <= 0.014 {
                full = CLog3.linearSlope * x + CLog3.linearOffset
            } else {
                full = CLog3.scale * log10(x * CLog3.slope + 1) + CLog3.positiveOffset
            }
            return Self.fullToLegal(full, bitDepth: bitDepth)

        case .djiDLog:
            if l <= 0.0078 { return 6.025 * l + 0.0929 }
            return log10(l * 0.9892 + 0.0108) * 0.256663 + 0.584555

        case .nikonNLog:
            if l < NLog.cut1 { return NLog.a * cbrt(l + NLog.b) }
            return NLog.c * log(l) + NLog.d

        case .fujiFLog2:
            if l < FLog2.cut1 { return FLog2.e * l + FLog2.f }
            return FLog2.c * log10(FLog2.a * l + FLog2.b) + FLog2.d
        }
    }

    /// The normalised code value of scene black. Sony, Canon, Nikon and Fujifilm
    /// all sit black well above zero to leave room for negative noise, so this is
    /// the number a "does the black level look right" check compares against.
    public var codeValueAtBlack: Double { codeValue(fromSceneLinear: 0) }

    // MARK: - Constants

    /// Apple Log. `sigma` is the paper's `c`, renamed only because `c` collides
    /// with the log-coefficient every other spec in this file calls `c`.
    private enum AppleLog {
        static let r0 = -0.05641088
        static let rT = 0.01
        static let sigma = 47.28711236
        static let beta = 0.00964052
        static let gamma = 0.08550479
        static let delta = 0.69336945
    }

    private enum VLog {
        static let cut1 = 0.01
        /// The encoded-domain breakpoint, not `cut1` run through the curve — the
        /// spec publishes both and they are deliberately not each other's image.
        static let cut2 = 0.181
        static let b = 0.00873
        static let c = 0.241514
        static let d = 0.598206
    }

    private enum CLog3 {
        static let scale = 0.42889912
        static let slope = 14.98325
        static let negativeOffset = 0.07623209
        static let positiveOffset = 0.069886632
        static let linearSlope = 2.3069815
        static let linearOffset = 0.073059361
        static let lowerBreak = 0.04076162
        static let upperBreak = 0.105357102
    }

    private enum NLog {
        static let cut1 = 0.328
        static let cut2 = 452.0 / 1023
        static let a = 650.0 / 1023
        static let b = 0.0075
        static let c = 150.0 / 1023
        static let d = 619.0 / 1023
    }

    private enum FLog2 {
        static let cut1 = 0.000889
        static let cut2 = 0.100686685370811
        static let a = 5.555556
        static let b = 0.064829
        static let c = 0.245281
        static let d = 0.384316
        static let e = 8.799461
        static let f = 0.092864
    }

    // MARK: - S-Log, the base curve S-Log2 is built on

    private static func sLogSceneLinear(_ full: Double) -> Double {
        let linear = full >= sLogCodeValueAtZero
            ? pow(10, (full - 0.616596 - 0.03) / 0.432699) - 0.037584
            : (full - 0.030001222851889303) / 5
        return linear * 0.9
    }

    private static func sLogCodeValue(_ reflectance: Double) -> Double {
        let x = reflectance / 0.9
        if x >= 0 { return 0.432699 * log10(x + 0.037584) + 0.616596 + 0.03 }
        return x * 5 + 0.030001222851889303
    }

    private static let sLogCodeValueAtZero = sLogCodeValue(0)

    // MARK: - Legal and full range

    // Some vendors publish their curve in full range and store it in legal
    // ("video") range; the offset is small enough to look like rounding and
    // large enough to lift blacks visibly if it is skipped in one direction.
    //
    // Both helpers work in *normalised* code values so callers never handle raw
    // integers. 12-bit is not the same as 10-bit here — S-Log2's 18% grey moves
    // by 2.5×10⁻⁴ between them — which is why the depth is a parameter rather
    // than a constant.

    // The legal range is defined at 8 bits — black 16, 219 codes of range — and
    // scales by a power of two with the depth, giving the familiar 64…940 at
    // 10 bits and 256…3760 at 12.

    private static func fullToLegal(_ v: Double, bitDepth: Int) -> Double {
        let scale = Double(1 << (bitDepth - 8))
        let maximum = Double((1 << bitDepth) - 1)
        return (16 * scale + v * 219 * scale) / maximum
    }

    private static func legalToFull(_ v: Double, bitDepth: Int) -> Double {
        let scale = Double(1 << (bitDepth - 8))
        let maximum = Double((1 << bitDepth) - 1)
        return (v * maximum - 16 * scale) / (219 * scale)
    }
}
