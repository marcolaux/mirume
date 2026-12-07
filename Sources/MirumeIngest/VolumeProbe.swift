import Foundation
import MirumeCore

/// Works out which volume a path lives on and what that volume can do.
///
/// The scheduler keys one work queue per volume, so this runs before any scan
/// and its answers decide the concurrency budgets and the prefetch key set.
public enum VolumeProbe {
    /// Resolve the volume a URL sits on. Returns `nil` only when the path cannot
    /// be reached at all.
    public static func traits(for url: URL) -> VolumeTraits? {
        let keys: Set<URLResourceKey> = [
            .volumeURLKey, .volumeUUIDStringKey, .volumeIsLocalKey,
            .volumeIsReadOnlyKey, .volumeSupportsPersistentIDsKey, .volumeNameKey,
        ]
        guard let values = try? url.resourceValues(forKeys: keys) else { return nil }

        let mountPoint = values.volume ?? URL(fileURLWithPath: "/")
        // A UUID is the durable identity, but SMB mounts routinely have none —
        // hence the mount-path fallback, which is stable for as long as the
        // mount lives and that is all the scheduler needs.
        let id: VolumeID
        if let uuid = values.volumeUUIDString, !uuid.isEmpty {
            id = VolumeID(rawValue: uuid)
        } else {
            id = VolumeID(mountPoint: mountPoint)
        }

        return VolumeTraits(
            id: id,
            mountPoint: mountPoint,
            // Absent the key, assume network. Being wrong in that direction
            // costs some throughput; being wrong the other way floods a NAS.
            isLocal: values.volumeIsLocal ?? false,
            isReadOnly: values.volumeIsReadOnly ?? false,
            supportsPersistentIDs: values.volumeSupportsPersistentIDs ?? false,
            isMounted: true
        )
    }

    /// Human-readable volume name, for reports.
    public static func name(for url: URL) -> String? {
        try? url.resourceValues(forKeys: [.volumeNameKey]).volumeName
    }

    /// Which identity keys this volume actually populates.
    ///
    /// This is risk-spike #2 from the plan: on SMB, volume UUID and document ID
    /// are expected to come back nil, which would make the partial content hash
    /// the only cross-session identity we have. Better to know that from a
    /// measurement than from a header comment.
    public struct IdentityAvailability: Sendable, Hashable {
        public var sampled: Int = 0
        public var hasVolumeUUID = false
        public var fileIdentifierCount = 0
        public var documentIdentifierCount = 0
        public var generationIdentifierCount = 0
        public var volumeIdentifierCount = 0
        /// The concrete type the generation identifier bridges to. It is
        /// declared opaque, so we record what we actually got rather than
        /// assuming it is data-shaped.
        public var generationIdentifierType: String?

        public var summary: String {
            guard sampled > 0 else { return "no files sampled" }
            func pct(_ n: Int) -> String { "\(n)/\(sampled)" }
            return """
            volumeUUID:           \(hasVolumeUUID ? "present" : "ABSENT — content hash is the only cross-session identity here")
            fileIdentifier:       \(pct(fileIdentifierCount))
            documentIdentifier:   \(pct(documentIdentifierCount))
            generationIdentifier: \(pct(generationIdentifierCount))\(generationIdentifierType.map { " (\($0))" } ?? "")
            volumeIdentifier:     \(pct(volumeIdentifierCount))
            """
        }
    }

    public static func probeIdentity(files: [URL], volumeRoot: URL) -> IdentityAvailability {
        var result = IdentityAvailability()
        result.hasVolumeUUID = (try? volumeRoot.resourceValues(forKeys: [.volumeUUIDStringKey]))?
            .volumeUUIDString?.isEmpty == false

        let keys: Set<URLResourceKey> = [
            .fileIdentifierKey, .documentIdentifierKey,
            .generationIdentifierKey, .volumeIdentifierKey,
        ]
        for url in files {
            guard let values = try? url.resourceValues(forKeys: keys) else { continue }
            result.sampled += 1
            let all = values.allValues
            if all[.fileIdentifierKey] != nil { result.fileIdentifierCount += 1 }
            if values.documentIdentifier != nil { result.documentIdentifierCount += 1 }
            if let gen = values.generationIdentifier {
                result.generationIdentifierCount += 1
                if result.generationIdentifierType == nil {
                    result.generationIdentifierType = String(describing: type(of: gen))
                }
            }
            if values.volumeIdentifier != nil { result.volumeIdentifierCount += 1 }
        }
        return result
    }
}
