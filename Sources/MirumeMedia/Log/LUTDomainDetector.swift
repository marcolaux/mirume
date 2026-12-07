import Foundation
import MirumeCore

/// How a LUT's input domain was decided, kept beside the decision so the
/// panel can say it ("from the file name") and so a user's own choice is
/// never overwritten by a re-detection.
public enum LUTDomainEvidence: String, Sendable, Hashable, Codable {
    /// This app's own header line, `# Input domain: <domain>` — a look the
    /// export sheet wrote, re-imported.
    case header
    /// `#LUMIXPHOTOSTYLE`: a Lumix camera LUT, which takes V-Log.
    case lumixHeader
    /// A log profile named in the filename (`S-Gamut3.Cine_S-Log3_to_709`).
    case filename
    /// A log profile named in the TITLE line.
    case title
    /// Nothing named; the table reads as a display look (sRGB in, sRGB out).
    case display
    /// Nothing named and the table reads as a log conversion: it expects a
    /// camera's log code values, but which camera's the table cannot say,
    /// so the user is asked rather than guessed at.
    case logUnknown
    /// The user chose.
    case user
}

public struct LUTDomainDetection: Sendable, Hashable {
    /// Nil only for `.logUnknown`: a log table whose curve must be chosen.
    public let domain: EditRecipe.LUTDomain?
    public let evidence: LUTDomainEvidence
}

/// Decides what a `.cube` expects on its input, so the LUT panel can stop
/// asking (the user, 2026-11-09: "ideally we don't need to select the color
/// space in the LUTs — overridable nice, but otherwise preferably hidden").
///
/// The order is the order of certainty: a header this app wrote, a vendor
/// marker, a profile named in the filename or title, and only then the
/// table's own shape — which can tell a display look from a log conversion
/// but never one log curve from another (V-Log and S-Log3 put mid-grey
/// within 0.02 of each other), and `LogToRec709`'s rule holds here too: a
/// conversion that looks plausible and is wrong is worse than a question.
public enum LUTDomainDetector {
    public static func detect(_ lut: CubeLUT, filename: String? = nil) -> LUTDomainDetection {
        for comment in lut.comments {
            if let domain = headerDomain(comment) {
                return LUTDomainDetection(domain: domain, evidence: .header)
            }
        }
        if lut.comments.contains(where: { $0.uppercased().hasPrefix("LUMIXPHOTOSTYLE") }) {
            return LUTDomainDetection(domain: .panasonicVLog, evidence: .lumixHeader)
        }
        if let filename, let domain = LUTLibrary.profile(forFilename: filename)?.lutDomain {
            return LUTDomainDetection(domain: domain, evidence: .filename)
        }
        if let domain = LUTLibrary.profile(forFilename: lut.name)?.lutDomain {
            return LUTDomainDetection(domain: domain, evidence: .title)
        }
        return isLogShaped(lut)
            ? LUTDomainDetection(domain: nil, evidence: .logUnknown)
            : LUTDomainDetection(domain: .displaySRGB, evidence: .display)
    }

    /// `Input domain: panasonicVLog` → the domain, as `CubeLUTWriter` spells it.
    static func headerDomain(_ comment: String) -> EditRecipe.LUTDomain? {
        let marker = "input domain:"
        guard let range = comment.lowercased().range(of: marker) else { return nil }
        let value = comment[range.upperBound...].trimmingCharacters(in: .whitespaces)
        return EditRecipe.LUTDomain(rawValue: value)
    }

    /// Whether the grey axis has a log conversion's shape. A camera's log
    /// code 0.75 is at least a stop over white (V-Log 0.6 is already scene
    /// white, Apple Log 0.75 some two stops over), so a conversion LUT puts
    /// display white there; a display look, identity or film, is still in
    /// the seventies. Mid-grey code (0.41–0.48 on every published curve)
    /// must come out as a mid-grey, and code 0.2 — well into every curve's
    /// toe — must be dark, which a display look at 0.2 is not quite.
    static func isLogShaped(_ lut: CubeLUT) -> Bool {
        let table = lut.data.withUnsafeBytes { Array($0.bindMemory(to: Float.self)) }
        func grey(_ v: Double) -> Double {
            let p = SIMD3(repeating: v)
            let normalized = SIMD3(
                LUTAdapter.domainCoordinate(p.x, lut.domainMin.x, lut.domainMax.x),
                LUTAdapter.domainCoordinate(p.y, lut.domainMin.y, lut.domainMax.y),
                LUTAdapter.domainCoordinate(p.z, lut.domainMin.z, lut.domainMax.z)
            )
            let out = LUTAdapter.sample(table, dimension: lut.dimension, at: normalized)
            return (out.x + out.y + out.z) / 3
        }
        let toe = grey(0.2), mid = grey(0.42), high = grey(0.75)
        return high >= 0.9 && (0.3...0.62).contains(mid) && toe <= 0.2
    }
}

public extension LogProfile {
    /// The LUT input domain a profile's LUT expects, where the recipe's
    /// domain list has it. S-Gamut3.Cine shares S-Log3's curve, and the
    /// adapter's S-Log3 entry carries S-Gamut3, the nearer of the two.
    /// Apple Log 2 and D-Log have no published curve here, and `userLUT`
    /// names no curve at all.
    var lutDomain: EditRecipe.LUTDomain? {
        switch self {
        case .appleLog: return .appleLog
        case .sonySLog3, .sonySLog3Cine: return .sonySLog3
        case .sonySLog2: return .sonySLog2
        case .panasonicVLog: return .panasonicVLog
        case .canonCLog3: return .canonCLog3
        case .nikonNLog: return .nikonNLog
        case .fujiFLog2: return .fujiFLog2
        case .djiDLogM: return .djiDLogM
        case .appleLog2, .djiDLog, .userLUT: return nil
        }
    }
}
