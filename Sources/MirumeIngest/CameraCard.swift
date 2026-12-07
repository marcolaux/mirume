import Foundation
import MirumeCore

/// A mounted volume laid out the way a camera lays out its card: a card in a
/// reader, or a camera in mass-storage mode (PLAN.md, "Card importer and Move").
///
/// Detection only ever looks at the top of the volume. Inserting a card costs
/// one layout check and nothing is scanned until the user asks.
///
/// The identity is `VolumeProbe`'s, which is the one the scanner registers, so
/// a card seen here and a card scanned later are the same volume. It is also
/// why cards are matched by volume and never by path: cameras give their cards
/// the same few names, so two different cards routinely mount at the same
/// `/Volumes/LUMIX`.
public struct CameraCard: Sendable, Hashable, Identifiable {
    public var traits: VolumeTraits
    public var name: String

    public var id: VolumeID { traits.id }
    public var url: URL { traits.mountPoint }

    public init(traits: VolumeTraits, name: String) {
        self.traits = traits
        self.name = name
    }

    /// Top-level folders that mark a camera's card. Stills and most video live
    /// under `DCIM`; the others are where video cameras put their clips.
    static let layouts = ["DCIM", "PRIVATE/M4ROOT", "PRIVATE/AVCHD", "AVCHD"]

    /// Every card mounted right now. Does file system work, some of it against
    /// whatever else is mounted, so call it off the main actor.
    public static func mounted() -> [CameraCard] {
        let keys: [URLResourceKey] = [.volumeIsLocalKey, .volumeIsRemovableKey, .volumeIsEjectableKey]
        let volumes = FileManager.default.mountedVolumeURLs(
            includingResourceValuesForKeys: keys, options: [.skipHiddenVolumes]
        ) ?? []
        return volumes.compactMap { volume in
            guard let values = try? volume.resourceValues(forKeys: Set(keys)),
                  canBeACard(
                    isLocal: values.volumeIsLocal ?? false,
                    isRemovable: values.volumeIsRemovable ?? false,
                    isEjectable: values.volumeIsEjectable ?? false
                  ),
                  hasCameraLayout(at: volume),
                  let traits = VolumeProbe.traits(for: volume)
            else { return nil }
            return CameraCard(traits: traits, name: VolumeProbe.name(for: volume) ?? volume.lastPathComponent)
        }
    }

    /// Local, so the check never reaches a NAS. Removable covers a card reader
    /// and ejectable a camera on USB, while the boot disk is neither.
    static func canBeACard(isLocal: Bool, isRemovable: Bool, isEjectable: Bool) -> Bool {
        isLocal && (isRemovable || isEjectable)
    }

    static func hasCameraLayout(at volume: URL) -> Bool {
        layouts.contains { layout in
            var isDirectory: ObjCBool = false
            let path = volume.appending(path: layout, directoryHint: .isDirectory).path(percentEncoded: false)
            return FileManager.default.fileExists(atPath: path, isDirectory: &isDirectory) && isDirectory.boolValue
        }
    }
}
