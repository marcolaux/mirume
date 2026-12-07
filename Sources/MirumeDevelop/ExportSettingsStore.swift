import Foundation

/// The export sheet's memory in the user defaults: one versioned blob,
/// `exportSettings.v1`, holding an `ExportPresetLibrary`.
///
/// The first time it is read, the settings of the single-preset sheet before
/// it are carried over: its saved presets (same ids, saving to the folder
/// chosen when exporting, their own file names), its last settings as a
/// ticked "Previous Settings" preset, and its folder. The old keys are left
/// where they are.
public enum ExportSettingsStore {
    public static let key = "exportSettings.v1"

    /// The keys of the sheet this replaced.
    public enum LegacyKey {
        public static let options = "exportOptions"
        public static let destination = "exportDestinationPath"
        public static let videoFormat = "exportVideoFormat"
        public static let presets = "exportPresets"
    }

    /// What the app supplies in the user's language.
    public struct Names {
        public var builtIn: (BuiltInExportPreset) -> String
        public var previousSettings: String

        public init(builtIn: @escaping (BuiltInExportPreset) -> String, previousSettings: String) {
            self.builtIn = builtIn
            self.previousSettings = previousSettings
        }
    }

    public static func load(from defaults: UserDefaults, names: Names) -> ExportPresetLibrary {
        if let data = defaults.data(forKey: key), let library = decode(data) {
            return library
        }
        return migrated(
            legacyPresets: defaults.data(forKey: LegacyKey.presets),
            legacyOptions: defaults.data(forKey: LegacyKey.options),
            legacyVideoFormat: defaults.string(forKey: LegacyKey.videoFormat),
            legacyFolder: defaults.string(forKey: LegacyKey.destination),
            names: names)
    }

    public static func save(_ library: ExportPresetLibrary, to defaults: UserDefaults) {
        if let data = try? JSONEncoder().encode(Blob(version: 1, library: library)) {
            defaults.set(data, forKey: key)
        }
    }

    // MARK: - Pieces, testable without a defaults domain

    struct Blob: Codable {
        var version: Int
        var library: ExportPresetLibrary
    }

    static func decode(_ data: Data) -> ExportPresetLibrary? {
        guard let blob = try? JSONDecoder().decode(Blob.self, from: data), blob.version == 1 else { return nil }
        return blob.library
    }

    /// The old sheet's single preset, as it was stored.
    private struct LegacyPreset: Decodable {
        var id: UUID
        var name: String
        var options: ExportOptions
        var videoFormat: VideoExporter.Format?
    }

    static func migrated(legacyPresets: Data?, legacyOptions: Data?, legacyVideoFormat: String?,
                         legacyFolder: String?, names: Names) -> ExportPresetLibrary {
        var library = ExportPresetLibrary.seeded(name: names.builtIn)
        let videoFormat = legacyVideoFormat.flatMap(VideoExporter.Format.init(rawValue:))

        func clips(_ format: VideoExporter.Format?) -> ExportPreset.ClipFormat {
            format == .prores422 ? .prores422 : .hevc
        }

        let old = legacyPresets.flatMap { try? JSONDecoder().decode([Lenient<LegacyPreset>].self, from: $0) }?
            .compactMap(\.value) ?? []
        for preset in old where library.preset(preset.id) == nil {
            library.presets.append(ExportPreset(
                id: preset.id, name: preset.name, fileTag: library.uniqueTag(ExportTemplate.tag(from: preset.name)),
                options: preset.options, clips: clips(preset.videoFormat), location: ExportLocation()))
        }

        if let data = legacyOptions, let options = try? JSONDecoder().decode(ExportOptions.self, from: data) {
            let previous = ExportPreset(
                name: names.previousSettings, fileTag: library.uniqueTag(ExportTemplate.tag(from: names.previousSettings)),
                options: options, clips: clips(videoFormat), location: ExportLocation())
            library.presets.append(previous)
            library.checked = [previous.id]
            library.selection = .preset(previous.id)
        }

        library.lastFolder = legacyFolder.flatMap { $0.isEmpty ? nil : $0 }
        return library
    }
}
