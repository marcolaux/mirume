import Foundation

/// A camera log gamma, identifying both a transfer curve and a source gamut.
///
/// Both halves matter: converting the curve without applying the gamut matrix
/// produces oversaturated, hue-shifted images that look *nearly* right, which is
/// the worst failure mode because it survives casual review.
///
/// Correction is display-only. See invariant 2 in PLAN.md — the source file is
/// never converted, proxied or rewritten.
public enum LogProfile: String, Sendable, Hashable, Codable, CaseIterable {
    case appleLog
    case appleLog2
    case sonySLog3          // S-Gamut3
    case sonySLog3Cine      // S-Gamut3.Cine
    case sonySLog2
    case panasonicVLog
    case canonCLog3
    case djiDLog
    case djiDLogM
    case nikonNLog
    case fujiFLog2
    /// A user-supplied `.cube` matched to this clip or camera.
    case userLUT

    public var displayName: String {
        switch self {
        case .appleLog: return "Apple Log"
        case .appleLog2: return "Apple Log 2"
        case .sonySLog3: return "S-Log3 / S-Gamut3"
        case .sonySLog3Cine: return "S-Log3 / S-Gamut3.Cine"
        case .sonySLog2: return "S-Log2"
        case .panasonicVLog: return "V-Log"
        case .canonCLog3: return "C-Log3"
        case .djiDLog: return "D-Log"
        case .djiDLogM: return "D-Log M"
        case .nikonNLog: return "N-Log"
        case .fujiFLog2: return "F-Log2"
        case .userLUT: return "Custom LUT"
        }
    }
}

/// How much we trust a log detection. Drives whether correction is applied
/// silently, applied with a badge, or offered rather than imposed.
public enum LogConfidence: Int, Sendable, Hashable, Codable, Comparable {
    /// Heuristic only — a `colr` mismatch or a flat histogram. Do not correct
    /// automatically; offer it.
    case low = 0
    /// Circumstantial but corroborated (colr mismatch + 10-bit + flat
    /// histogram). Correct, but badge the clip with the assumed profile so a
    /// wrong guess is visible and one click from being fixed.
    case medium = 1
    /// Definitive: an Apple Log transfer-function tag, a Sony XML
    /// `CaptureGammaEquation`, or a vendor atom. Correct silently.
    case high = 2

    public static func < (a: LogConfidence, b: LogConfidence) -> Bool { a.rawValue < b.rawValue }

    /// Medium and high auto-apply; medium additionally shows a badge.
    public var appliesAutomatically: Bool { self >= .medium }
    public var showsBadge: Bool { self == .medium || self == .low }
}

/// How a profile came to be associated with a clip. A user's explicit choice
/// always wins and is remembered per camera model.
public enum LogProfileOrigin: String, Sendable, Hashable, Codable {
    case formatDescriptionTag   // Tier 0, free during Pass B
    case vendorSidecar          // Tier 1, e.g. Sony XDROOT XML
    case vendorAtom             // Tier 0, e.g. DJI udta, Canon CNCV
    case heuristic              // colr mismatch, bit depth
    case histogram              // Tier 2, piggybacks on the poster-frame decode
    case userPerClip
    case userPerCameraModel
}

public struct LogDetection: Sendable, Hashable, Codable {
    public var profile: LogProfile
    public var confidence: LogConfidence
    public var origin: LogProfileOrigin

    public init(profile: LogProfile, confidence: LogConfidence, origin: LogProfileOrigin) {
        self.profile = profile
        self.confidence = confidence
        self.origin = origin
    }

    public var isUserSpecified: Bool {
        origin == .userPerClip || origin == .userPerCameraModel
    }
}
