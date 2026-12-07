import Foundation
import MirumeCore

public extension LogProfile {
    /// The tokens a `.cube` filename must contain, in any order, to be taken as
    /// this profile's LUT.
    ///
    /// Vendors name their LUTs to be read by people, not parsed:
    /// `S-Gamut3.Cine_S-Log3_to_LC-709TypeA.cube`,
    /// `DJI_Mavic3_DLogM_to_Rec709.cube`. Matching on a set of tokens rather than
    /// on the whole name survives that, and the longest match winning is what
    /// keeps `dlogm` from being read as `dlog` — the two are different curves,
    /// and confusing them is a visible mis-grade rather than a near miss.
    var lutFilenameTokens: [String] {
        switch self {
        case .appleLog: return ["applelog"]
        case .appleLog2: return ["applelog2"]
        case .sonySLog3: return ["slog3"]
        case .sonySLog3Cine: return ["slog3", "cine"]
        case .sonySLog2: return ["slog2"]
        case .panasonicVLog: return ["vlog"]
        case .canonCLog3: return ["clog3"]
        case .djiDLog: return ["dlog"]
        case .djiDLogM: return ["dlogm"]
        case .nikonNLog: return ["nlog"]
        case .fujiFLog2: return ["flog2"]
        // The profile that *is* a LUT: it is chosen by the user pointing at a
        // file, never by guessing from a name.
        case .userLUT: return []
        }
    }
}

/// The folder a user drops vendor `.cube` files into, and the rule that decides
/// which clip each one applies to.
///
/// A LUT found here overrides the analytic conversion for that profile — the
/// plan's own escape hatch for anyone who prefers the vendor look to our neutral
/// technical one, and the only path available for D-Log M and Apple Log 2.
public struct LUTLibrary: Sendable {
    public let directory: URL

    public init(directory: URL = LUTLibrary.defaultDirectory) {
        self.directory = directory
    }

    /// `~/Library/Application Support/Mirume/LUTs`.
    ///
    /// Non-sandboxed, so this is the real path and a user can open it in Finder
    /// and drop files in — which is the whole interaction.
    public static var defaultDirectory: URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? URL(fileURLWithPath: NSHomeDirectory()).appending(path: "Library/Application Support")
        return base.appending(path: "Mirume/LUTs")
    }

    /// Every `.cube` in the folder. An absent folder is not an error — it is the
    /// ordinary state for a user who has never dropped a LUT in.
    public func availableLUTs() -> [URL] {
        let contents = try? FileManager.default.contentsOfDirectory(
            at: directory,
            includingPropertiesForKeys: nil,
            options: [.skipsHiddenFiles, .skipsSubdirectoryDescendants]
        )
        return (contents ?? [])
            .filter { $0.pathExtension.lowercased() == "cube" }
            .sorted { $0.lastPathComponent < $1.lastPathComponent }
    }

    /// The LUT file for a profile, or nil if the user has not supplied one.
    ///
    /// `availableLUTs` is sorted by name and `first` therefore resolves two
    /// equally good candidates to the alphabetically first, rather than to
    /// whatever order the directory happened to enumerate in.
    public func lutURL(for profile: LogProfile) -> URL? {
        guard !profile.lutFilenameTokens.isEmpty else { return nil }
        return availableLUTs().first {
            Self.profile(forFilename: $0.deletingPathExtension().lastPathComponent) == profile
        }
    }

    /// Which profile a filename names — the whole matching rule, in the only
    /// direction that is safe to ask it in.
    ///
    /// Asking instead "does this file match *my* profile" reads
    /// `DJI_DLogM_to_709` as a D-Log table, because "dlogm" contains "dlog".
    /// A filename has one best profile, so the ranking has to happen across
    /// profiles for a given file.
    static func profile(forFilename name: String) -> LogProfile? {
        let normalized = normalized(name)
        return LogProfile.allCases
            .filter { profile in
                let tokens = profile.lutFilenameTokens
                return !tokens.isEmpty && tokens.allSatisfy { normalized.contains($0) }
            }
            .max { score(for: $0) < score(for: $1) }
    }

    private static func score(for profile: LogProfile) -> Int {
        profile.lutFilenameTokens.reduce(0) { $0 + $1.count }
    }

    public func lut(for profile: LogProfile) throws -> CubeLUT? {
        guard let url = lutURL(for: profile) else { return nil }
        return try CubeLUT.load(contentsOf: url)
    }

    /// Lowercased, with everything that is not a letter or digit removed — so
    /// `S-Gamut3.Cine_S-Log3` and `sgamut3cine slog3` are the same name.
    static func normalized(_ name: String) -> String {
        name.lowercased().filter { $0.isLetter || $0.isNumber }
    }
}
