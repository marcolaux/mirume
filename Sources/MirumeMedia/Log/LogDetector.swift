import AVFoundation
import CoreMedia
import Foundation
import MirumeCore

/// What detection concluded about a clip.
///
/// `notLog` is a first-class answer, not the absence of one. Wrongly applying a
/// log conversion to footage that was already Rec.709 looks crushed and
/// contrasty — worse than doing nothing — so evidence that a clip is *not* log
/// is worth as much as evidence that it is, and it is what stops the histogram
/// tier from second-guessing a camera that already told us.
public enum LogDetectionOutcome: Sendable, Equatable {
    case log(LogDetection)
    case notLog(origin: LogProfileOrigin)
    case unknown

    public var detection: LogDetection? {
        if case let .log(detection) = self { return detection }
        return nil
    }

    /// Whether to correct without asking. Only medium and high do, and only a
    /// `.log` outcome ever does.
    public var appliesAutomatically: Bool {
        detection?.confidence.appliesAutomatically ?? false
    }
}

/// The `CoreMedia`-flavoured half of `ClipColorEvidence`.
///
/// The struct itself lives in `MirumeCore` so Pass B can fill it without
/// depending on this module; the comparisons against `kCMFormatDescription*`
/// constants live here, where the framework that defines them is in scope and a
/// constant cannot be mistyped into a Swift string literal.
public extension ClipColorEvidence {
    /// A **709** transfer function paired with wide primaries.
    ///
    /// Nearly always log or a mis-tag: a camera that genuinely shot Rec.709 has
    /// no reason to claim Rec.2020 or P3 primaries. Circumstantial on its own,
    /// which is why it never produces high confidence by itself — and the reason
    /// the inverse reading ("709 transfer means not log") is unsafe, since this
    /// is what log footage from three major vendors actually looks like.
    ///
    /// A Rec.2020 transfer function is deliberately **not** suspicious, even
    /// though its curve is near enough identical to 709's that Apple documents
    /// the two as equivalent. Paired with 2020 primaries it is simply coherent
    /// wide-gamut tagging, and treating it as a mismatch would put a correction
    /// on legitimately-tagged footage — the failure this whole confidence policy
    /// exists to avoid. PLAN.md names the 709 pairing specifically.
    var hasColrMismatch: Bool {
        guard let transferFunction, let colorPrimaries else { return false }
        let is709Transfer = transferFunction == (kCMFormatDescriptionTransferFunction_ITU_R_709_2 as String)
        let isWide = colorPrimaries == (kCMFormatDescriptionColorPrimaries_ITU_R_2020 as String)
            || colorPrimaries == (kCMFormatDescriptionColorPrimaries_P3_D65 as String)
        return is709Transfer && isWide
    }

    /// An HDR *display* transfer function. Not log, ever — PQ and HLG are how
    /// finished HDR is delivered, and the system tone-maps them itself.
    var hasDisplayHDRTransfer: Bool {
        guard let transferFunction else { return false }
        return transferFunction == (kCMFormatDescriptionTransferFunction_SMPTE_ST_2084_PQ as String)
            || transferFunction == (kCMFormatDescriptionTransferFunction_ITU_R_2100_HLG as String)
    }

    /// An Apple device tags Apple Log whenever it shoots it, so a clip from one
    /// carrying no log tag is definitively not log.
    ///
    /// The only vendor this reasoning is available for: it depends on Apple
    /// writing the tag unconditionally, which no other camera maker does.
    var isAppleDeviceWithoutLogTag: Bool {
        logTransferFunction == nil && vendor.contains("apple")
    }
}

/// Tiered log detection, priced by what each tier costs.
///
/// - **Tier 0** is free: it reads a format description we already loaded.
/// - **Tier 1** is one small read, and only for a clip that has a Sony sidecar
///   Pass A already told us about. It is definitive rather than heuristic, and
///   it is the highest-value non-Apple detection in the feature.
/// - **Tier 2** is free too, but happens later — it rides along with the poster
///   frame the grid decodes anyway. See `refine(_:with:)`.
public struct LogDetector: Sendable {
    public init() {}

    // MARK: - Gathering

    public func detect(clip url: URL) async -> LogDetectionOutcome {
        let asset = AVURLAsset(url: url, options: [AVURLAssetPreferPreciseDurationAndTimingKey: false])
        return await detect(asset: asset, url: url)
    }

    /// The same, on an asset the caller already holds — the player's, or the
    /// one the poster frame is about to be pulled from. Every `AVURLAsset`
    /// costs a `moov` parse, which on a NAS is a megabyte and a round trip,
    /// and minting a second one here for a clip something else has open was
    /// exactly that paid twice.
    public func detect(asset: AVURLAsset, url: URL) async -> LogDetectionOutcome {
        guard let evidence = await evidence(for: asset) else { return .unknown }
        // Tier 1 costs a read, so it is never spent guessing: only Sony writes
        // the sidecar, and probing beside every clip from every other vendor
        // was a failed open per clip — twenty thousand of them on a
        // ten-thousand-clip shoot, to learn nothing.
        let sidecar = evidence.vendor.contains("sony") ? SonyClipMetadata.gamma(besideClip: url) : nil
        return evaluate(evidence, sidecar: sidecar)
    }

    public func evidence(for asset: AVAsset) async -> ClipColorEvidence? {
        guard let track = try? await asset.loadTracks(withMediaType: .video).first,
              let format = try? await track.load(.formatDescriptions).first
        else { return nil }

        let extensions = CMFormatDescriptionGetExtensions(format) as? [String: Any] ?? [:]
        func string(_ key: CFString) -> String? { extensions[key as String] as? String }

        var evidence = ClipColorEvidence(
            logTransferFunction: string(kCMFormatDescriptionExtension_LogTransferFunction),
            transferFunction: string(kCMFormatDescriptionExtension_TransferFunction),
            colorPrimaries: string(kCMFormatDescriptionExtension_ColorPrimaries),
            bitsPerComponent: extensions[kCMFormatDescriptionExtension_BitsPerComponent as String] as? Int
        )

        // One metadata load, everything read out of it. Identifiers vary by
        // container and by vendor, so this matches on what the identifier
        // contains rather than on an exhaustive list of keys that would silently
        // miss the next camera.
        // The per-format lists are the superset; `.metadata` is the common
        // subset of the same items and would only be read twice.
        var items: [AVMetadataItem] = []
        for format in (try? await asset.load(.availableMetadataFormats)) ?? [] {
            items += (try? await asset.loadMetadata(for: format)) ?? []
        }
        for item in items {
            guard let value = try? await item.load(.stringValue), !value.isEmpty else { continue }
            let identifier = item.identifier?.rawValue.lowercased() ?? ""
            if identifier.contains("make") { evidence.make = value }
            if identifier.contains("model") { evidence.model = value }
            evidence.metadataStrings.append(value.lowercased())
        }

        return evidence
    }

    // MARK: - The rules

    /// Tier 0 and Tier 1, in the order their evidence deserves.
    public func evaluate(_ evidence: ClipColorEvidence, sidecar: SonyGamma? = nil) -> LogDetectionOutcome {
        // Apple says so outright. Nothing else can outrank a format tag whose
        // only purpose is to name the log curve.
        if let tag = evidence.logTransferFunction {
            if tag == (kCVImageBufferLogTransferFunction_AppleLog as String) {
                return .log(LogDetection(profile: .appleLog, confidence: .high, origin: .formatDescriptionTag))
            }
            if #available(macOS 26.0, *), tag == (kCVImageBufferLogTransferFunction_AppleLog2 as String) {
                return .log(LogDetection(profile: .appleLog2, confidence: .high, origin: .formatDescriptionTag))
            }
        }

        // Sony's own XML, which states the gamma rather than implying it — in
        // both directions.
        if let sidecar {
            switch sidecar {
            case .sLog3Cine: return .log(LogDetection(profile: .sonySLog3Cine, confidence: .high, origin: .vendorSidecar))
            case .sLog3: return .log(LogDetection(profile: .sonySLog3, confidence: .high, origin: .vendorSidecar))
            case .sLog2: return .log(LogDetection(profile: .sonySLog2, confidence: .high, origin: .vendorSidecar))
            case .rec709, .hlg: return .notLog(origin: .vendorSidecar)
            }
        }

        // A vendor atom naming its own gamma. D-Log M is checked first for the
        // same reason the LUT matcher ranks it first: "dlogm" contains "dlog".
        if let profile = vendorAtomProfile(in: evidence.metadataStrings) {
            return .log(LogDetection(profile: profile, confidence: .high, origin: .vendorAtom))
        }

        // The two negatives Tier 0 can state rather than guess, checked only
        // after every positive signal above has had its say — a clip carrying
        // both an Apple Log tag and an HDR transfer is log, and the tag is the
        // more specific claim.
        //
        // Note what is deliberately *not* here: "the transfer function says
        // Rec.709, therefore not log". Sony, Panasonic and Canon routinely tag
        // log footage that way — it is the strongest positive signal this
        // detector has — so the inverse reading would mark real log footage as
        // ordinary and store a verdict that stops anything looking again.
        if evidence.hasDisplayHDRTransfer || evidence.isAppleDeviceWithoutLogTag {
            return .notLog(origin: .formatDescriptionTag)
        }

        // Circumstantial: a 709 transfer function on wide primaries. Corroborated
        // by 10-bit it is worth correcting with a badge; on its own it is worth
        // offering, never imposing.
        guard evidence.hasColrMismatch, let profile = profileForVendor(evidence.vendor) else {
            return .unknown
        }
        return .log(LogDetection(
            profile: profile,
            confidence: evidence.isTenBitOrDeeper ? .medium : .low,
            origin: .heuristic
        ))
    }

    private func vendorAtomProfile(in strings: [String]) -> LogProfile? {
        let joined = strings.joined(separator: " ")
        func mentions(_ needles: [String]) -> Bool { needles.contains { joined.contains($0) } }

        if mentions(["d-log m", "dlogm", "d-logm", "dlog m"]) { return .djiDLogM }
        if mentions(["d-log", "dlog"]) { return .djiDLog }
        if mentions(["v-log", "vlog"]) { return .panasonicVLog }
        if mentions(["s-log3", "slog3"]) { return .sonySLog3 }
        if mentions(["s-log2", "slog2"]) { return .sonySLog2 }
        if mentions(["c-log3", "clog3", "canon log 3"]) { return .canonCLog3 }
        if mentions(["n-log", "nlog"]) { return .nikonNLog
        }
        if mentions(["f-log2", "flog2"]) { return .fujiFLog2 }
        return nil
    }

    /// Which log a body shoots, for a clip whose colour tagging says "log" but
    /// not which one. A guess about the profile, never about whether it is log.
    private func profileForVendor(_ vendor: String) -> LogProfile? {
        if vendor.contains("sony") { return .sonySLog3 }
        if vendor.contains("panasonic") || vendor.contains("lumix") { return .panasonicVLog }
        if vendor.contains("canon") { return .canonCLog3 }
        if vendor.contains("nikon") { return .nikonNLog }
        if vendor.contains("fujifilm") || vendor.contains("fuji") { return .fujiFLog2 }
        if vendor.contains("dji") { return .djiDLog }
        if vendor.contains("apple") { return .appleLog }
        return nil
    }

    // MARK: - Tier 2

    /// Confirms or downgrades a Tier-0 guess with the poster frame's histogram.
    ///
    /// **It never initiates a detection.** A flat-looking frame is not evidence
    /// of log — fog, a white wall and an underexposed interior all read flat —
    /// so this tier only moves confidence for a clip something else already
    /// suspected, and never touches a definitive answer.
    public func refine(_ outcome: LogDetectionOutcome, with flatness: LumaFlatness) -> LogDetectionOutcome {
        guard case let .log(detection) = outcome, detection.origin == .heuristic else { return outcome }

        switch (detection.confidence, flatness.looksLog) {
        case (.low, true):
            return .log(LogDetection(profile: detection.profile, confidence: .medium, origin: .histogram))
        case (.medium, false):
            // The colour tagging said log and the picture disagrees. Offer it
            // rather than imposing it: a wrongly corrected clip is the failure
            // that looks like broken footage.
            return .log(LogDetection(profile: detection.profile, confidence: .low, origin: .histogram))
        default:
            return outcome
        }
    }
}
