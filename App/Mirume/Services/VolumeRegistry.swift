import Foundation
import MirumeCore
import MirumeIngest

/// Which volume a file is on, cached by mount point.
///
/// `VolumeProbe.traits(for:)` is a `stat`. Doing one per thumbnail — just to
/// decide which budget the read draws on — would put a round trip in front of
/// every read on precisely the volume we are trying not to hammer. A mount
/// point covers everything beneath it, so one probe per volume is enough.
///
/// The deepest mount wins, because mount points nest: `/Volumes/NAS/Trip` is
/// on the NAS, not on `/`.
actor VolumeRegistry {
    private var traitsByMountPoint: [String: VolumeTraits] = [:]
    /// Every mount the system has, longest first, and when it was read.
    ///
    /// Only *remembered* mounts used to be consulted, and `/` covers every
    /// path. Once any local file had been probed, a file on the NAS matched
    /// `/` first, was never probed itself, and drew on the local disk's
    /// budget — a separate queue, wider concurrency, nothing shared with the
    /// scan reading the same share. Asking which mount a path is really on
    /// first is a kernel call, not a round trip to the volume.
    private var systemMounts: [String] = []
    private var systemMountsReadAt: ContinuousClock.Instant?
    private static let systemMountsLifetime: Duration = .seconds(2)

    func traits(for url: URL) -> VolumeTraits {
        let path = url.lexicalPath
        let mount = systemMount(covering: path)
        if let mount, let known = traitsByMountPoint[mount] { return known }

        guard let probed = VolumeProbe.traits(for: url) else { return Self.fallback }
        remember(probed)
        // Also under the system's spelling of the mount, so the lookup above
        // hits next time even if the probe spells it differently — a miss
        // there is a `stat` on the volume per tile.
        if let mount { traitsByMountPoint[mount] = probed }
        return probed
    }

    /// Re-probes a volume we already know, to notice an unmount.
    ///
    /// An unmounted volume is offline, never missing: the caller stops
    /// generating thumbnails for it and shows what the cache already holds.
    func refreshedTraits(for url: URL) -> VolumeTraits {
        guard let probed = VolumeProbe.traits(for: url) else { return Self.fallback }
        remember(probed)
        return probed
    }

    /// The deepest mount point the system reports above `path`.
    private func systemMount(covering path: String) -> String? {
        let now = ContinuousClock.now
        if systemMountsReadAt.map({ now - $0 > Self.systemMountsLifetime }) ?? true {
            systemMounts = (FileManager.default.mountedVolumeURLs(includingResourceValuesForKeys: nil, options: []) ?? [])
                .map { $0.lexicalPath }
                .sorted { $0.count > $1.count }
            systemMountsReadAt = now
        }
        return systemMounts.first { Self.mountPoint($0, covers: path) }
    }

    private func remember(_ traits: VolumeTraits) {
        let mount = traits.mountPoint.lexicalPath
        traitsByMountPoint[mount] = traits
    }

    /// Prefix matching on path components, not characters: `/Volumes/NAS` must
    /// not claim a file under `/Volumes/NASTY`.
    private static func mountPoint(_ mount: String, covers path: String) -> Bool {
        if mount == "/" { return true }
        return path == mount || path.hasPrefix(mount + "/")
    }

    /// Used when the filesystem tells us nothing — treat it as local, which
    /// errs toward more concurrency on a disk that is probably an SSD, rather
    /// than throttling everything to network speed.
    private static let fallback = VolumeTraits(
        id: VolumeID(mountPoint: URL(filePath: "/")),
        mountPoint: URL(filePath: "/"),
        isLocal: true
    )
}
