import Foundation

/// The gamma a Sony body wrote into its own clip metadata.
///
/// `rec709` and `hlg` matter as much as the log values do: they are the only
/// definitive evidence available that a clip is *not* log, and they are what
/// stops a heuristic from correcting footage that was already graded for display.
public enum SonyGamma: String, Sendable, Equatable, CaseIterable {
    case sLog3Cine
    case sLog3
    case sLog2
    case rec709
    case hlg
}

/// Tier 1: `XDROOT/Clip/C0001M01.XML`, the file Sony writes beside every clip.
///
/// One small read, and only for a clip whose sidecar Pass A has already seen —
/// and unlike everything else at this end of the feature it is *definitive*
/// rather than circumstantial. `CaptureGammaEquation` is the camera stating the
/// gamma it recorded, which makes this the highest-value non-Apple detection
/// available.
public enum SonyClipMetadata {
    /// Reads the gamma from a sidecar whose path is already known.
    ///
    /// Preferred over `gamma(besideClip:)` wherever the caller has enumerated
    /// the directory already — a scan has, and asking the volume whether a file
    /// exists that it listed a moment ago is a round trip bought for nothing.
    public static func gamma(atSidecar url: URL) -> SonyGamma? {
        guard let data = try? Data(contentsOf: url, options: .mappedIfSafe),
              let text = String(data: data, encoding: .utf8)
                  ?? String(data: data, encoding: .isoLatin1)
        else { return nil }
        return gamma(inXML: text)
    }

    /// The name Sony gives a clip's sidecar: the clip's own basename plus
    /// `M01`, alongside it. Exposed so a caller holding a directory listing can
    /// match against it instead of probing the filesystem.
    public static func sidecarBasename(forClipNamed filename: String) -> String {
        (filename as NSString).deletingPathExtension + "M01"
    }

    /// Looks for the sidecar beside a clip and reads its gamma.
    ///
    /// One open rather than a directory listing: on a NAS holding a thousand
    /// clips, enumerating a folder per clip costs more than the read this tier
    /// is trying to be cheap about. One spelling only — Sony writes `.XML`,
    /// and on the case-insensitive volumes cards and shares nearly always are,
    /// a second try in lower case was a guaranteed repeat of the first miss.
    public static func gamma(besideClip url: URL) -> SonyGamma? {
        let base = url.deletingPathExtension()
        let sidecar = base.deletingLastPathComponent()
            .appending(path: base.lastPathComponent + "M01.XML")
        return gamma(atSidecar: sidecar)
    }

    /// Reads `CaptureGammaEquation` out of the XML.
    ///
    /// Bodies disagree about how they write it — an attribute on `VideoFrame` on
    /// some, an `<Item name="…" value="…">` pair on others — so this takes the
    /// first quoted value after the keyword that is a gamma it recognises, and
    /// ignores the structure entirely. Being unable to name the gamma is a fine
    /// outcome; guessing at it is not.
    static func gamma(inXML text: String) -> SonyGamma? {
        let lowered = text.lowercased()
        guard let keyword = lowered.range(of: "capturegammaequation") else { return nil }

        for quoted in lowered[keyword.upperBound...].split(separator: "\"") {
            if let gamma = gamma(named: String(quoted)) { return gamma }
        }
        return nil
    }

    static func gamma(named value: String) -> SonyGamma? {
        let name = value.trimmingCharacters(in: .whitespacesAndNewlines)
        // Longest first: "s-log3-cine" contains "s-log3", and they are different
        // gamuts through the same curve.
        if name.contains("s-log3-cine") || name.contains("slog3cine") { return .sLog3Cine }
        if name.contains("s-log3") || name.contains("slog3") { return .sLog3 }
        if name.contains("s-log2") || name.contains("slog2") { return .sLog2 }
        if name.hasPrefix("hlg") { return .hlg }
        if name.contains("709") { return .rec709 }
        return nil
    }
}
