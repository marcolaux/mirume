import Foundation
import MirumeCore

/// Turns a URL plus its prefetched resource values into an `ObservedFile`.
///
/// Everything here must come from values the bulk directory query already
/// returned. If a field needs its own round trip it does not belong in Pass A —
/// it belongs in Pass B, on a budget, off the critical path.
public enum ObservedFileBuilder {
    /// Every spelling of a root path that an enumerated URL might carry.
    ///
    /// This exists because `standardizedFileURL` rewrites `/private/tmp` to
    /// `/tmp` and `/private/var` to `/var`, while the URLs coming back from an
    /// enumeration keep the `/private` form. Matching one against the other
    /// fails, and the failure is silent: the old fallback returned the bare
    /// filename, which flattened an entire tree into its root — no error, no
    /// crash, just a Sources sidebar with no subfolders and a relink that could
    /// never match. Compare against all the spellings instead of guessing one.
    public static func rootPathCandidates(for root: URL) -> [String] {
        var candidates: [String] = []
        var seen = Set<String>()
        func add(_ path: String) {
            guard !path.isEmpty, seen.insert(path).inserted else { return }
            candidates.append(path)
        }

        for url in [root, root.standardizedFileURL, root.resolvingSymlinksInPath()] {
            let path = url.path
            add(path)
            // `resolvingSymlinksInPath` only resolves `/tmp` to `/private/tmp`
            // for a path that exists, so the alias is added explicitly rather
            // than depending on the filesystem being consulted. Prefixing an
            // unrelated path with `/private` is harmless — it simply never
            // matches.
            if path.hasPrefix("/private/") {
                add(String(path.dropFirst("/private".count)))
            } else {
                add("/private" + path)
            }
        }
        return candidates
    }

    /// Path relative to the dropped root, in the form Core expects: no leading
    /// separator, no `./`.
    ///
    /// Used by the serial enumerator, where Foundation hands back the URL and we
    /// have to work out where it sits. The parallel walker does not need this —
    /// it knows each directory's relative path already and appends the entry
    /// name, which is exact by construction.
    ///
    /// Returns nil when the URL cannot be placed under the root at all. That is
    /// a real failure and the caller must treat it as one; inventing a plausible
    /// path here is what caused the bug described above.
    public static func relativePath(of url: URL, rootPathCandidates candidates: [String]) -> String? {
        let relative = url.relativePath
        if !relative.isEmpty, !relative.hasPrefix("/") {
            return relative.hasPrefix("./") ? String(relative.dropFirst(2)) : relative
        }
        let full = url.path
        for candidate in candidates {
            let prefix = candidate.hasSuffix("/") ? candidate : candidate + "/"
            if full.hasPrefix(prefix) { return String(full.dropFirst(prefix.count)) }
        }
        return nil
    }

    public static func make(
        url: URL,
        relativePath: String,
        rootID: RootID,
        volumeID: VolumeID,
        values: URLResourceValues?
    ) -> ObservedFile {
        let filename = values?.name ?? url.lastPathComponent
        let ext = url.pathExtension

        return ObservedFile(
            rootID: rootID,
            relativePath: relativePath,
            filename: filename,
            fileExtension: ext,
            // Extension, never `.contentTypeKey`. This reads like premature
            // optimisation until it is measured: asking for the content type
            // during enumeration costs 15.6× on local APFS and 3.5× on SMB
            // (scanbench, 2026-09-01). The local number is the worse one,
            // because there is no network latency for the Launch Services
            // lookup to hide behind.
            kind: MediaClassifier.kind(forExtension: ext),
            volumeID: volumeID,
            size: Int64(values?.fileSize ?? 0),
            modificationDate: values?.contentModificationDate,
            creationDate: values?.creationDate,
            inode: inode(from: values),
            documentID: documentID(from: values),
            generationID: generationID(from: values)
        )
    }

    // MARK: - Identity field extraction
    //
    // These three keys have no typed accessor on `URLResourceValues`, or have
    // one whose type does not match what Core stores, so each needs its own
    // careful unwrap. Getting these wrong is silent: identity matching just
    // quietly falls through to the content-hash path and every scan pays for a
    // hash it did not need.

    /// `.fileIdentifierKey` has no typed accessor and bridges as an `NSNumber`.
    static func inode(from values: URLResourceValues?) -> UInt64? {
        guard let raw = values?.allValues[.fileIdentifierKey] else { return nil }
        if let number = raw as? NSNumber { return number.uint64Value }
        if let value = raw as? UInt64 { return value }
        if let value = raw as? Int, value >= 0 { return UInt64(value) }
        return nil
    }

    static func documentID(from values: URLResourceValues?) -> UInt64? {
        guard let id = values?.documentIdentifier, id >= 0 else { return nil }
        return UInt64(id)
    }

    /// The generation identifier is declared opaque — "an object you can compare
    /// for equality" — with no promised representation. We need bytes to store,
    /// so unwrap what it actually is and archive it only as a last resort.
    /// Returning nil is safe: it degrades cache invalidation to (size, mtime),
    /// which is what we would have done anyway on volumes without the key.
    static func generationID(from values: URLResourceValues?) -> Data? {
        guard let generation = values?.generationIdentifier else { return nil }
        if let data = generation as? Data { return data }
        if let data = generation as? NSData { return data as Data }
        if let number = generation as? NSNumber {
            var value = number.uint64Value
            return withUnsafeBytes(of: &value) { Data($0) }
        }
        return try? NSKeyedArchiver.archivedData(
            withRootObject: generation, requiringSecureCoding: true
        )
    }
}
