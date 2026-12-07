import Foundation
import MirumeCore

/// A named bundle of `URLResourceKey`s to prefetch while enumerating a directory.
///
/// Prefetching is the whole ballgame on a network volume. Asking for keys up
/// front lets the OS answer the directory listing with one bulk query
/// (`getattrlistbulk`, or one SMB2 QUERY_DIRECTORY) instead of a `stat` round
/// trip per file. Asking for the *wrong* keys can undo that entirely: a key the
/// bulk query cannot satisfy forces a per-file round trip, which on a 5 ms link
/// turns a 10,000 file scan into a 50 second one.
///
/// Which keys are free is a property of the volume, not of the code, so the sets
/// here are deliberately incremental — `scanbench` times them against each other
/// and the marginal cost of each key falls out of the difference.
public struct ResourceKeySet: Sendable, Hashable {
    public let name: String
    /// Ordered for stable reporting; the API takes an array anyway.
    public let keys: [URLResourceKey]
    /// When true, enumerate with `includingPropertiesForKeys: nil`. This is the
    /// SMB fallback path: some servers fail an enumeration outright when handed
    /// a key array they cannot satisfy, and asking for nothing always works.
    public let usesNilKeys: Bool

    public init(name: String, keys: [URLResourceKey], usesNilKeys: Bool = false) {
        self.name = name
        self.keys = keys
        self.usesNilKeys = usesNilKeys
    }

    public var keysOrNil: [URLResourceKey]? { usesNilKeys ? nil : keys }

    // MARK: - Incremental measurement ladder

    /// The bare minimum needed to walk a tree at all: is this a file, a
    /// directory, and what is it called.
    public static let structural = ResourceKeySet(name: "structural", keys: [
        .isRegularFileKey, .isDirectoryKey, .isSymbolicLinkKey, .nameKey,
    ])

    /// Structural plus everything the grid needs to render a correctly ordered
    /// row: size and the dates. This is the floor for a usable Pass A — with
    /// this set the grid is sorted correctly before Pass B has read a byte.
    public static let baseline = ResourceKeySet(name: "baseline", keys:
        structural.keys + [.fileSizeKey, .contentModificationDateKey, .creationDateKey]
    )

    /// Baseline plus the inode. **Measured, and it is expensive on SMB.**
    ///
    /// Against `//krst@NAS/share` (2026-09-01, `scanbench`), on two independent
    /// trees, warm cache, parallel walker:
    ///
    /// | tree | baseline | +fileIdentifier | ratio |
    /// |---|---|---|---|
    /// | Trip2026, 8789 files | 0.072 s | 0.783 s | **10.8×** |
    /// | 2022 Bali, 698 files | 0.013 s | 0.054 s | **4.1×** |
    ///
    /// That is a reproducible ~60–80 µs per file *with directory metadata
    /// already cached*, which means the inode is not being served out of the
    /// bulk directory response — it is fetched per file. Cold, at this share's
    /// measured ~8 ms per-file overhead, that would be roughly 80 s for a
    /// 10,000 file drop. On local APFS the same key measures 0.96–1.04×, i.e.
    /// free.
    ///
    /// Hence the per-volume key set: local gets it, SMB does not.
    public static let identity = ResourceKeySet(name: "identity(+fileIdentifier)", keys:
        baseline.keys + [.fileIdentifierKey]
    )

    /// Identity plus the document ID, which survives renames and safe-saves
    /// where it is supported at all.
    ///
    /// Measured cost *on top of* `identity`: none (10.6× vs 10.8× on the same
    /// tree — inside the noise). The whole penalty belongs to `.fileIdentifierKey`,
    /// so if a volume ever proves cheap enough to ask for the inode, the other
    /// identity keys come along for free. On this SMB share `documentIdentifier`
    /// comes back nil regardless.
    public static let identityDocument = ResourceKeySet(name: "identity+documentIdentifier", keys:
        identity.keys + [.documentIdentifierKey]
    )

    /// Adds the generation identifier, a sharper cache invalidator than
    /// (size, mtime).
    ///
    /// Not for the reason three of us independently wrote down: an xattr write
    /// does **not** move `contentModificationDate`. Verified on APFS — tagging a
    /// file moves `ctime` only, and mtime changes solely on a data-fork write.
    /// That is why a Finder tag leaves a file's modification date alone.
    ///
    /// The actual advantage is resolution. mtime is second-granular on several
    /// filesystems, so a file rewritten within the same second at the same byte
    /// count is invisible to a size+mtime comparison — and an export overwriting
    /// its own output is exactly that shape. The generation identifier is a
    /// counter the filesystem bumps on any data-fork write, so it catches the
    /// case regardless of timing.
    ///
    /// Measured **present on SMB** (2026-09-01), contrary to what the research
    /// predicted, so thumbnail validity can prefer it over size+mtime on the NAS
    /// too — and it costs nothing extra there, since the whole enumeration
    /// penalty belongs to `.fileIdentifierKey` (see `identity`).
    public static let identityGeneration = ResourceKeySet(name: "identity+generationIdentifier", keys:
        identityDocument.keys + [.generationIdentifierKey]
    )

    /// Everything Pass A could conceivably want.
    public static let full = ResourceKeySet(name: "full", keys:
        identityGeneration.keys + [.volumeIdentifierKey, .isPackageKey]
    )

    /// **Never ship this.** `.contentTypeKey` is a Launch Services lookup per
    /// item; it is measured only to keep the cost of the mistake documented in
    /// numbers rather than folklore. Measured at 15.6× baseline on local APFS
    /// and 3.5× on SMB — the local number is worse because there is no network
    /// latency for it to hide behind.
    public static let contentTypeTrap = ResourceKeySet(name: "TRAP(+contentType)", keys:
        baseline.keys + [.contentTypeKey]
    )

    /// The SMB fallback: ask for nothing, `stat` later only where needed.
    public static let none = ResourceKeySet(name: "none(nil keys)", keys: [], usesNilKeys: true)

    /// The ladder `scanbench` walks, cheapest first.
    public static let measurementLadder: [ResourceKeySet] = [
        .none, .structural, .baseline, .identity, .identityDocument,
        .identityGeneration, .full, .contentTypeTrap,
    ]

    // MARK: - Production selection

    /// The set Pass A actually uses for a volume.
    ///
    /// Measured, not assumed: on SMB `.fileIdentifierKey` costs 4–11× (see
    /// `identity`), so network volumes get the lean set. A missing inode costs a
    /// content hash later, on our own bandwidth budget and off the critical
    /// path; a per-file fetch during enumeration costs the user a visibly slow
    /// drop, which is the one thing Pass A exists to prevent.
    ///
    /// This is also why the inode is not load-bearing for NAS identity anyway:
    /// the same share reports `volumeSupportsPersistentIDs == false`, so its
    /// inodes are valid within a session only and the content hash is the real
    /// cross-session identity there.
    public static func forEnumeration(_ traits: VolumeTraits) -> ResourceKeySet {
        traits.isLocal ? .full : .baseline
    }
}
