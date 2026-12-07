import Foundation

/// Capture One's process recipe: a named set of export settings — format,
/// size, colour, metadata, file name, what clips become — and where its
/// files go. Several can be ticked for one export; each photo is written
/// once per ticked preset.
public struct ExportPreset: Sendable, Hashable, Codable, Identifiable {
    public var id: UUID
    public var name: String
    /// What `{preset}` writes into a file or folder name: `web`, `full-85`.
    /// Never translated, so file names don't change with the app's language.
    public var fileTag: String
    /// Format, size, colour, metadata, and the file name template.
    public var options: ExportOptions
    public var clips: ClipFormat
    public var location: ExportLocation
    /// The built-in this preset started as, which Restore resets it to.
    public var builtIn: BuiltInExportPreset?

    public init(id: UUID = UUID(), name: String, fileTag: String? = nil, options: ExportOptions = ExportOptions(),
                clips: ClipFormat = .hevc, location: ExportLocation = .init(), builtIn: BuiltInExportPreset? = nil) {
        self.id = id
        self.name = name
        self.fileTag = fileTag ?? ExportTemplate.tag(from: name)
        self.options = options
        self.clips = clips
        self.location = location
        self.builtIn = builtIn
    }

    /// What a clip becomes under a preset.
    public enum ClipFormat: String, Sendable, Hashable, Codable, CaseIterable {
        case hevc, prores422
        /// The preset is for photos; clips are left out of it.
        case skip

        public var videoFormat: VideoExporter.Format? {
            switch self {
            case .hevc: .hevc
            case .prores422: .prores422
            case .skip: nil
            }
        }
    }

    private enum CodingKeys: String, CodingKey {
        case id, name, fileTag, options, clips, location, builtIn
    }

    /// Lenient per field, so a preset saved by another version keeps what it
    /// can. Only the id and name are required.
    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(UUID.self, forKey: .id)
        name = try c.decode(String.self, forKey: .name)
        let tag = ((try? c.decodeIfPresent(String.self, forKey: .fileTag)) ?? nil).map(ExportTemplate.cleanTag)
        fileTag = (tag?.isEmpty == false ? tag : nil) ?? ExportTemplate.tag(from: name)
        options = (try? c.decodeIfPresent(ExportOptions.self, forKey: .options)) ?? ExportOptions()
        clips = (try? c.decodeIfPresent(ClipFormat.self, forKey: .clips)) ?? .hevc
        location = (try? c.decodeIfPresent(ExportLocation.self, forKey: .location)) ?? ExportLocation()
        builtIn = (try? c.decodeIfPresent(BuiltInExportPreset.self, forKey: .builtIn)) ?? nil
    }
}

/// Where a preset's files go: a base, and a subfolder template under it
/// (`ExportTemplate`'s folder tokens; empty for none).
public struct ExportLocation: Sendable, Hashable, Codable {
    public enum Base: Sendable, Hashable, Codable {
        /// The folder chosen in the export sheet.
        case chosenWhenExporting
        /// The original's own folder; needs a subfolder, so nothing is ever
        /// written beside the originals themselves.
        case nextToOriginal
        /// A folder the preset keeps.
        case folder(path: String)
    }

    public var base: Base
    public var subfolder: String

    public init(base: Base = .chosenWhenExporting, subfolder: String = "") {
        self.base = base
        self.subfolder = subfolder
    }

    /// The default subfolder beside an original.
    public static let defaultSubfolder = "export"
}

/// A named set of presets, by reference: editing a preset changes every
/// group it is in. Ticking a group ticks its members.
public struct ExportPresetGroup: Sendable, Hashable, Codable, Identifiable {
    public var id: UUID
    public var name: String
    public var members: [UUID]

    public init(id: UUID = UUID(), name: String, members: [UUID] = []) {
        self.id = id
        self.name = name
        self.members = members
    }
}

/// The six presets the app ships, with stable ids so Restore finds them and
/// groups keep pointing at them.
public enum BuiltInExportPreset: String, Sendable, Hashable, Codable, CaseIterable {
    case instagram, web, fullHD, hd720, full100, full85

    public var id: UUID {
        let index: UInt8 = switch self {
        case .instagram: 1
        case .web: 2
        case .fullHD: 3
        case .hd720: 4
        case .full100: 5
        case .full85: 6
        }
        // A fixed namespace, the last byte the preset: never a force unwrap
        // of a UUID string.
        return UUID(uuid: (0x1F, 0x3A, 0x6C, 0x52, 0x9D, 0x04, 0x4E, 0x7B,
                           0xA1, 0x58, 0x2C, 0x00, 0x00, 0x00, 0x00, index))
    }

    /// The English name; the app seeds its own translation.
    public var defaultName: String {
        switch self {
        case .instagram: "Instagram"
        case .web: "Web"
        case .fullHD: "Full HD"
        case .hd720: "720"
        case .full100: "Full 100%"
        case .full85: "Full 85%"
        }
    }

    public var fileTag: String {
        switch self {
        case .instagram: "instagram"
        case .web: "web"
        case .fullHD: "fullhd"
        case .hd720: "720"
        case .full100: "full-100"
        case .full85: "full-85"
        }
    }

    /// The preset as shipped, named `name`.
    public func preset(named name: String) -> ExportPreset {
        let (quality, size, metadata, clips): (Double, ExportOptions.Size, ExportOptions.Metadata, ExportPreset.ClipFormat) =
            switch self {
            case .instagram: (0.9, .fit(width: 1080, height: 1350), .noGPS, .hevc)
            case .web: (0.85, .longEdge(2048), .noGPS, .hevc)
            case .fullHD: (0.9, .longEdge(1920), .all, .hevc)
            case .hd720: (0.85, .longEdge(1280), .all, .hevc)
            case .full100: (1, .original, .all, .prores422)
            case .full85: (0.85, .original, .all, .hevc)
            }
        var options = ExportOptions(format: .jpeg(quality: quality), size: size, colorSpace: .sRGB,
                                    metadata: metadata, naming: "{name}-{preset}")
        options.dontEnlarge = true
        return ExportPreset(id: id, name: name, fileTag: fileTag, options: options, clips: clips,
                            location: ExportLocation(base: .nextToOriginal, subfolder: ExportLocation.defaultSubfolder),
                            builtIn: self)
    }
}
