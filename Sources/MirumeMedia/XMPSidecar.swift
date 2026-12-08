import CryptoKit
import Darwin
import Foundation
import ImageIO
import MirumeCore

/// The `.xmp` sidecar beside a media file: read, merge, write.
///
/// The only file this app ever places in the user's folders, and only when
/// the user turns sidecar writing on (PLAN.md, invariant 3 and the write
/// inventory). The media file itself is never opened for writing; the
/// sidecar is read, changed in memory, and replaced atomically, keeping every
/// property we did not set (Lightroom's, Bridge's, Immich's, anyone's).
///
/// Develop settings (`crs:`) carry a guard. We write them only when the
/// sidecar has none, or when the `crs:` it holds is still exactly what we
/// wrote last (`mirume:crsHash`). Develop settings from anywhere else,
/// including a Lightroom edit made after ours, are never overwritten.
///
/// Keywords (`dc:subject`) carry none, deliberately. A develop edit destroyed
/// is work lost; keywords are a shared, unordered bag that Lightroom, Bridge
/// and Immich all write routinely, and refusing on foreign content would make
/// the writer refuse on every Lightroom-managed folder — i.e. always. The
/// database is the canonical copy of this app's tag set; the sidecar is the
/// interchange format. So keywords are last-writer-wins on the
/// `dc:subject` property alone, and every other property in the file is still
/// preserved exactly as the `crs:` path preserves it.
public enum XMPSidecar {
    public static let crsNamespace = "http://ns.adobe.com/camera-raw-settings/1.0/"
    public static let ownNamespace = "http://ns.laux.wtf/mirume/1.0/"
    public static let dcNamespace = "http://purl.org/dc/elements/1.1/"
    public static let xmpNamespace = "http://ns.adobe.com/xap/1.0/"
    public static let lrNamespace = "http://ns.adobe.com/lightroom/1.0/"
    static let crsPrefix = "crs"
    static let ownPrefix = "mirume"
    static let dcPrefix = "dc"
    static let xmpPrefix = "xmp"
    static let lrPrefix = "lr"
    static let hashKey = "crsHash"

    /// What a single sidecar read extracts for scan reconciliation: keywords,
    /// `xmp:Rating` (-1 rejected, 0…5 stars), and `xmp:Label` (color label).
    public struct SidecarMetadata: Sendable, Equatable {
        public var keywords: [String]?
        public var rating: Int?
        public var label: String?

        public init(keywords: [String]? = nil, rating: Int? = nil, label: String? = nil) {
            self.keywords = keywords
            self.rating = rating
            self.label = label
        }
    }

    /// One property value: plain text, or an ordered list of texts (a tone
    /// curve's points).
    public enum Value: Sendable, Hashable {
        case text(String)
        case list([String])
    }

    /// Who owns the develop settings in a sidecar.
    public enum DevelopState: Sendable, Equatable {
        /// No sidecar, or one without `crs:`.
        case none
        /// `crs:` exactly as we last wrote it.
        case ours
        /// `crs:` written or changed by another application.
        case foreign
    }

    public enum Outcome: Sendable, Equatable {
        case written
        /// Already as asked: nothing written.
        case unchanged
        /// Another application's develop settings: left alone.
        case refusedForeign
    }

    public enum SidecarError: Error, Equatable {
        case unreadable
        case encodeFailed
        /// The sidecar changed while we were merging, twice running.
        case changedDuringWrite
    }

    // MARK: - Where

    /// The sidecar for a media file: an existing `IMG_1234.xmp` (Adobe's
    /// naming) or `IMG_1234.CR3.xmp`, preferring the first; a new one is
    /// `IMG_1234.xmp`.
    public static func url(for media: URL) -> URL {
        let adobe = media.deletingPathExtension().appendingPathExtension("xmp")
        let full = media.appendingPathExtension("xmp")
        let fm = FileManager.default
        if fm.fileExists(atPath: adobe.path) { return adobe }
        if fm.fileExists(atPath: full.path) { return full }
        return adobe
    }

    // MARK: - Develop settings

    /// Who owns the develop settings of `media`'s sidecar.
    public static func developState(for media: URL) throws -> DevelopState {
        let sidecar = url(for: media)
        guard let snapshot = try read(sidecar) else { return .none }
        return state(of: snapshot.metadata)
    }

    /// The develop settings (`crs:`) of `media`'s sidecar, whoever wrote them:
    /// every top-level property that is plain text or an ordered list, keyed
    /// by name without the prefix. Structured ones (masks, looks) are left
    /// out. Empty when there is no sidecar or it has none. Read-only.
    public static func developSettings(for media: URL) throws -> [String: Value] {
        guard let snapshot = try read(url(for: media)) else { return [:] }
        var values: [String: Value] = [:]
        CGImageMetadataEnumerateTagsUsingBlock(snapshot.metadata, nil, nil) { _, tag in
            guard (CGImageMetadataTagCopyNamespace(tag) as String?) == crsNamespace,
                  let name = CGImageMetadataTagCopyName(tag) as String? else { return true }
            switch CGImageMetadataTagGetType(tag) {
            case .string:
                values[name] = .text((CGImageMetadataTagCopyValue(tag) as? String) ?? "")
            case .arrayOrdered:
                let items = (CGImageMetadataTagCopyValue(tag) as? [CGImageMetadataTag]) ?? []
                values[name] = .list(items.map { (CGImageMetadataTagCopyValue($0) as? String) ?? "" })
            default:
                break
            }
            return true
        }
        return values
    }

    /// Replaces our develop settings in `media`'s sidecar with `values`
    /// (keys are `crs:` property names without the prefix). An empty
    /// dictionary removes them. Refused when the sidecar's develop settings
    /// are another application's.
    @discardableResult
    public static func writeDevelopSettings(_ values: [String: Value], for media: URL) throws -> Outcome {
        let sidecar = url(for: media)
        precondition(sidecar.standardizedFileURL != media.standardizedFileURL, "a sidecar is never its media")
        // Once more if the file changed under us between read and replace.
        for _ in 0..<2 {
            let snapshot = try read(sidecar)
            let existing = snapshot?.metadata
            switch existing.map(state(of:)) ?? .none {
            case .foreign: return .refusedForeign
            case .ours where canonicalCRS(of: existing) == canonical(values): return .unchanged
            case .none where values.isEmpty: return .unchanged
            default: break
            }

            let merged = existing.flatMap { CGImageMetadataCreateMutableCopy($0) } ?? CGImageMetadataCreateMutable()
            register(merged)
            removeDevelopSettings(from: merged)
            if !values.isEmpty {
                for (key, value) in values.sorted(by: { $0.key < $1.key }) {
                    guard let tag = tag(value, name: key, namespace: crsNamespace, prefix: crsPrefix) else {
                        throw SidecarError.encodeFailed
                    }
                    CGImageMetadataSetTagWithPath(merged, nil, "\(crsPrefix):\(key)" as CFString, tag)
                }
                CGImageMetadataSetValueWithPath(merged, nil, "\(ownPrefix):\(hashKey)" as CFString,
                                                hash(canonical(values)) as CFString)
            }
            guard let data = CGImageMetadataCreateXMPData(merged, nil) as Data? else { throw SidecarError.encodeFailed }

            if try replace(sidecar, with: data, expecting: snapshot?.stamp) { return .written }
        }
        throw SidecarError.changedDuringWrite
    }

    // MARK: - Keywords

    /// The `dc:subject` keywords of `media`'s sidecar, in file order.
    ///
    /// Nil when there is no sidecar file — absent is not empty: absent means
    /// nothing to reconcile, empty means the sidecar says "no keywords".
    /// Order-sensitive as read, because the reader's callers compare sets,
    /// not sequences.
    public static func keywords(for media: URL) throws -> [String]? {
        try keywords(atSidecar: url(for: media))
    }

    /// The same read when the caller already holds the sidecar's own path —
    /// the scanner, which has the sidecar's file row in hand and must not
    /// re-derive which naming it uses.
    public static func keywords(atSidecar sidecar: URL) throws -> [String]? {
        guard let snapshot = try read(sidecar) else { return nil }
        return keywords(in: snapshot.metadata) ?? []
    }

    /// Replaces the `dc:subject` keywords in `media`'s sidecar with `keywords`,
    /// preserving every other property. Also keeps any existing
    /// `lr:hierarchicalSubject` bag consistent so Lightroom and Capture One do
    /// not resurrect removed keywords on their next sync. No ownership guard —
    /// see the type comment for why keywords differ from develop settings.
    @discardableResult
    public static func writeKeywords(_ keywords: [String], for media: URL) throws -> Outcome {
        let sidecar = url(for: media)
        precondition(sidecar.standardizedFileURL != media.standardizedFileURL, "a sidecar is never its media")
        let wanted = Self.normalized(keywords)
        for _ in 0..<2 {
            let snapshot = try read(sidecar)
            let existing = snapshot.flatMap { Self.keywords(in: $0.metadata) }
            let existingHierarchical = snapshot.flatMap { Self.hierarchicalKeywords(in: $0.metadata) }
            let nextHierarchical = existingHierarchical.map { Self.syncedHierarchical($0, with: wanted) }
            if let existing {
                let hierarchicalUnchanged = existingHierarchical.map { Set($0) } == nextHierarchical.map { Set($0) }
                if Set(existing) == Set(wanted), hierarchicalUnchanged { return .unchanged }
            } else if wanted.isEmpty {
                return .unchanged
            }

            let merged = snapshot.flatMap { CGImageMetadataCreateMutableCopy($0.metadata) } ?? CGImageMetadataCreateMutable()
            CGImageMetadataRegisterNamespaceForPrefix(merged, dcNamespace as CFString, dcPrefix as CFString, nil)
            CGImageMetadataRemoveTagWithPath(merged, nil, "\(dcPrefix):subject" as CFString)
            if !wanted.isEmpty {
                let elements = wanted.compactMap {
                    CGImageMetadataTagCreate(dcNamespace as CFString, dcPrefix as CFString, "subject" as CFString,
                                             .string, $0 as CFString)
                }
                // An rdf:Bag, like Lightroom writes: keywords have no order.
                if let tag = CGImageMetadataTagCreate(dcNamespace as CFString, dcPrefix as CFString,
                                                      "subject" as CFString, .arrayUnordered, elements as CFArray) {
                    CGImageMetadataSetTagWithPath(merged, nil, "\(dcPrefix):subject" as CFString, tag)
                } else {
                    throw SidecarError.encodeFailed
                }
            }
            if let nextHierarchical {
                CGImageMetadataRegisterNamespaceForPrefix(merged, lrNamespace as CFString, lrPrefix as CFString, nil)
                CGImageMetadataRemoveTagWithPath(merged, nil, "\(lrPrefix):hierarchicalSubject" as CFString)
                if !nextHierarchical.isEmpty {
                    let lrElements = nextHierarchical.compactMap {
                        CGImageMetadataTagCreate(lrNamespace as CFString, lrPrefix as CFString,
                                                 "hierarchicalSubject" as CFString, .string, $0 as CFString)
                    }
                    if let lrTag = CGImageMetadataTagCreate(lrNamespace as CFString, lrPrefix as CFString,
                                                            "hierarchicalSubject" as CFString,
                                                            .arrayUnordered, lrElements as CFArray) {
                        CGImageMetadataSetTagWithPath(merged, nil, "\(lrPrefix):hierarchicalSubject" as CFString, lrTag)
                    }
                }
            }
            guard let data = CGImageMetadataCreateXMPData(merged, nil) as Data? else { throw SidecarError.encodeFailed }

            if try replace(sidecar, with: data, expecting: snapshot?.stamp) { return .written }
        }
        throw SidecarError.changedDuringWrite
    }

    // MARK: - Ratings & Labels

    /// Reads keywords, `xmp:Rating` and `xmp:Label` in a single sidecar read.
    /// Returns nil when no sidecar exists at `sidecar`.
    public static func readMetadata(atSidecar sidecar: URL) throws -> SidecarMetadata? {
        guard let snapshot = try read(sidecar) else { return nil }
        return metadata(in: snapshot.metadata)
    }

    public static func readMetadata(for media: URL) throws -> SidecarMetadata? {
        try readMetadata(atSidecar: url(for: media))
    }

    /// Reads `xmp:Rating` (-1 rejected, 0…5 stars) and normalized `xmp:Label`
    /// from any `CGImageMetadata` (sidecar or embedded image metadata).
    public static func metadata(in metadata: CGImageMetadata) -> SidecarMetadata {
        var rating: Int?
        var label: String?
        CGImageMetadataEnumerateTagsUsingBlock(metadata, nil, nil) { _, tag in
            guard (CGImageMetadataTagCopyNamespace(tag) as String?) == xmpNamespace,
                  let name = CGImageMetadataTagCopyName(tag) as String? else { return true }
            if name == "Rating" {
                if let str = CGImageMetadataTagCopyValue(tag) as? String,
                   let parsed = Int(str.trimmingCharacters(in: .whitespacesAndNewlines)),
                   (-1...5).contains(parsed) {
                    rating = parsed
                } else if let num = CGImageMetadataTagCopyValue(tag) as? NSNumber {
                    let parsed = num.intValue
                    if (-1...5).contains(parsed) { rating = parsed }
                }
            } else if name == "Label", let raw = CGImageMetadataTagCopyValue(tag) as? String {
                let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
                if !trimmed.isEmpty {
                    label = ColorLabel(xmpLabel: trimmed)?.xmpName ?? trimmed
                }
            }
            return true
        }
        return SidecarMetadata(keywords: keywords(in: metadata), rating: rating, label: label)
    }

    /// Writes `xmp:Rating` and `xmp:Label` to `media`'s `.xmp` sidecar,
    /// preserving every other property (`crs:`, `dc:subject`, `lr:`, IPTC, EXIF).
    /// Never creates a sidecar for an empty/unrated value.
    @discardableResult
    public static func writeRating(_ rating: Rating, for media: URL) throws -> Outcome {
        let sidecar = url(for: media)
        precondition(sidecar.standardizedFileURL != media.standardizedFileURL, "a sidecar is never its media")
        let wantedRating = rating.xmpRatingValue
        let wantedLabel = rating.colorLabel?.xmpName
            ?? rating.label?.trimmingCharacters(in: .whitespacesAndNewlines).nilIfEmpty

        for _ in 0..<2 {
            let snapshot = try read(sidecar)
            let existing = snapshot.map { Self.metadata(in: $0.metadata) }
            if let existing {
                if existing.rating == wantedRating && existing.label == wantedLabel {
                    return .unchanged
                }
            } else if wantedRating == nil && wantedLabel == nil {
                return .unchanged
            }

            let merged = snapshot.flatMap { CGImageMetadataCreateMutableCopy($0.metadata) } ?? CGImageMetadataCreateMutable()
            CGImageMetadataRegisterNamespaceForPrefix(merged, xmpNamespace as CFString, xmpPrefix as CFString, nil)
            CGImageMetadataRemoveTagWithPath(merged, nil, "\(xmpPrefix):Rating" as CFString)
            CGImageMetadataRemoveTagWithPath(merged, nil, "\(xmpPrefix):Label" as CFString)

            if let wantedRating {
                guard let tag = CGImageMetadataTagCreate(
                    xmpNamespace as CFString, xmpPrefix as CFString, "Rating" as CFString,
                    .string, "\(wantedRating)" as CFString
                ) else { throw SidecarError.encodeFailed }
                CGImageMetadataSetTagWithPath(merged, nil, "\(xmpPrefix):Rating" as CFString, tag)
            }
            if let wantedLabel {
                guard let tag = CGImageMetadataTagCreate(
                    xmpNamespace as CFString, xmpPrefix as CFString, "Label" as CFString,
                    .string, wantedLabel as CFString
                ) else { throw SidecarError.encodeFailed }
                CGImageMetadataSetTagWithPath(merged, nil, "\(xmpPrefix):Label" as CFString, tag)
            }

            guard let data = CGImageMetadataCreateXMPData(merged, nil) as Data? else { throw SidecarError.encodeFailed }
            if try replace(sidecar, with: data, expecting: snapshot?.stamp) { return .written }
        }
        throw SidecarError.changedDuringWrite
    }

    static func hierarchicalKeywords(in metadata: CGImageMetadata) -> [String]? {
        var found: [String]?
        CGImageMetadataEnumerateTagsUsingBlock(metadata, nil, nil) { _, tag in
            guard (CGImageMetadataTagCopyNamespace(tag) as String?) == lrNamespace,
                  (CGImageMetadataTagCopyName(tag) as String?) == "hierarchicalSubject" else { return true }
            switch CGImageMetadataTagGetType(tag) {
            case .arrayUnordered, .arrayOrdered:
                let items = (CGImageMetadataTagCopyValue(tag) as? [CGImageMetadataTag]) ?? []
                found = items.compactMap { CGImageMetadataTagCopyValue($0) as? String }
            case .string:
                found = [(CGImageMetadataTagCopyValue(tag) as? String) ?? ""]
            default:
                break
            }
            return true
        }
        return found?.map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
    }

    /// Keeps existing Lightroom/C1 hierarchical paths whose leaf tag is still in
    /// `wanted`, drops removed leaves, and appends newly added flat tags.
    static func syncedHierarchical(_ existing: [String], with wanted: [String]) -> [String] {
        guard !wanted.isEmpty else { return [] }
        let wantedLower = Set(wanted.map { $0.lowercased() })
        var kept: [String] = []
        var coveredLeaves: Set<String> = []
        for entry in existing {
            let leaf = entry.split(separator: "|").last.map { String($0).trimmingCharacters(in: .whitespacesAndNewlines) } ?? entry
            let key = leaf.lowercased()
            if wantedLower.contains(key) {
                kept.append(entry)
                coveredLeaves.insert(key)
            }
        }
        for kw in wanted where !coveredLeaves.contains(kw.lowercased()) {
            kept.append(kw)
        }
        return normalized(kept)
    }

    /// The keywords a sidecar's `dc:subject` holds, or nil when the sidecar
    /// has no such property. Trims and drops empties as read.
    static func keywords(in metadata: CGImageMetadata) -> [String]? {
        var found: [String]?
        CGImageMetadataEnumerateTagsUsingBlock(metadata, nil, nil) { _, tag in
            guard (CGImageMetadataTagCopyNamespace(tag) as String?) == dcNamespace,
                  (CGImageMetadataTagCopyName(tag) as String?) == "subject" else { return true }
            switch CGImageMetadataTagGetType(tag) {
            case .arrayUnordered, .arrayOrdered:
                let items = (CGImageMetadataTagCopyValue(tag) as? [CGImageMetadataTag]) ?? []
                found = items.compactMap { CGImageMetadataTagCopyValue($0) as? String }
            case .string:
                // A single keyword without an array — some tools write it.
                found = [(CGImageMetadataTagCopyValue(tag) as? String) ?? ""]
            default:
                break
            }
            return true
        }
        return found?.map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
    }

    /// Trimmed, empties dropped, exact duplicates removed, in a stable order
    /// for writing. Case is left alone: the database owns canonical spellings;
    /// the file gets exactly what it was given.
    static func normalized(_ keywords: [String]) -> [String] {
        var seen: Set<String> = []
        var result: [String] = []
        for keyword in keywords {
            let trimmed = keyword.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty, seen.insert(trimmed).inserted {
                result.append(trimmed)
            }
        }
        return result.sorted()
    }

    // MARK: - Reading

    struct Snapshot {
        let metadata: CGImageMetadata
        let stamp: Stamp
    }

    /// What the file looked like when read, to notice a change before replacing it.
    struct Stamp: Equatable {
        let size: Int
        let modified: Date
        let digest: String
    }

    static func read(_ sidecar: URL) throws -> Snapshot? {
        guard FileManager.default.fileExists(atPath: sidecar.path) else { return nil }
        let data: Data
        do { data = try Data(contentsOf: sidecar) } catch { throw SidecarError.unreadable }
        guard let metadata = CGImageMetadataCreateFromXMPData(data as CFData) else { throw SidecarError.unreadable }
        return Snapshot(metadata: metadata, stamp: try stamp(sidecar, data: data))
    }

    static func stamp(_ url: URL, data: Data) throws -> Stamp {
        let values = try url.resourceValues(forKeys: [.fileSizeKey, .contentModificationDateKey])
        return Stamp(size: values.fileSize ?? data.count, modified: values.contentModificationDate ?? .distantPast,
                     digest: hash(data))
    }

    static func state(of metadata: CGImageMetadata) -> DevelopState {
        let crs = canonicalCRS(of: metadata)
        guard !crs.isEmpty else { return .none }
        guard let mutable = CGImageMetadataCreateMutableCopy(metadata) else { return .foreign }
        register(mutable)
        let stored = CGImageMetadataCopyStringValueWithPath(mutable, nil, "\(ownPrefix):\(hashKey)" as CFString) as String?
        return stored == hash(crs) ? .ours : .foreign
    }

    /// Every top-level `crs:` property as canonical text, so what we wrote and
    /// what a sidecar holds compare equal exactly when they mean the same.
    /// Anything structured (masks, looks) has no text form here and so never
    /// matches anything we wrote.
    static func canonicalCRS(of metadata: CGImageMetadata?) -> String {
        guard let metadata else { return "" }
        var values: [String: Value] = [:]
        var structured = false
        CGImageMetadataEnumerateTagsUsingBlock(metadata, nil, nil) { _, tag in
            guard (CGImageMetadataTagCopyNamespace(tag) as String?) == crsNamespace,
                  let name = CGImageMetadataTagCopyName(tag) as String? else { return true }
            switch CGImageMetadataTagGetType(tag) {
            case .string:
                values[name] = .text((CGImageMetadataTagCopyValue(tag) as? String) ?? "")
            case .arrayOrdered:
                let items = (CGImageMetadataTagCopyValue(tag) as? [CGImageMetadataTag]) ?? []
                values[name] = .list(items.map { (CGImageMetadataTagCopyValue($0) as? String) ?? "" })
            default:
                structured = true
                values[name] = .text("\u{1}structured")
            }
            return true
        }
        return structured ? "\u{1}structured" + canonical(values) : canonical(values)
    }

    static func canonical(_ values: [String: Value]) -> String {
        values.sorted { $0.key < $1.key }.map { key, value in
            switch value {
            case .text(let text): "\(key)=\(text)"
            case .list(let items): "\(key)=[\(items.joined(separator: "|"))]"
            }
        }.joined(separator: "\n")
    }

    static func hash(_ text: String) -> String { hash(Data(text.utf8)) }

    static func hash(_ data: Data) -> String {
        SHA256.hash(data: data).prefix(16).map { String(format: "%02x", $0) }.joined()
    }

    // MARK: - Writing

    static func register(_ metadata: CGMutableImageMetadata) {
        CGImageMetadataRegisterNamespaceForPrefix(metadata, crsNamespace as CFString, crsPrefix as CFString, nil)
        CGImageMetadataRegisterNamespaceForPrefix(metadata, ownNamespace as CFString, ownPrefix as CFString, nil)
    }

    /// Every top-level `crs:` property and our hash. Only called once the
    /// develop settings are known to be ours or absent.
    static func removeDevelopSettings(from metadata: CGMutableImageMetadata) {
        var names: [String] = []
        CGImageMetadataEnumerateTagsUsingBlock(metadata, nil, nil) { _, tag in
            if (CGImageMetadataTagCopyNamespace(tag) as String?) == crsNamespace,
               let name = CGImageMetadataTagCopyName(tag) as String? {
                names.append(name)
            }
            return true
        }
        for name in names { CGImageMetadataRemoveTagWithPath(metadata, nil, "\(crsPrefix):\(name)" as CFString) }
        CGImageMetadataRemoveTagWithPath(metadata, nil, "\(ownPrefix):\(hashKey)" as CFString)
    }

    static func tag(_ value: Value, name: String, namespace: String, prefix: String) -> CGImageMetadataTag? {
        switch value {
        case .text(let text):
            return CGImageMetadataTagCreate(namespace as CFString, prefix as CFString, name as CFString,
                                            .string, text as CFString)
        case .list(let items):
            let elements = items.compactMap {
                CGImageMetadataTagCreate(namespace as CFString, prefix as CFString, name as CFString,
                                         .string, $0 as CFString)
            }
            return CGImageMetadataTagCreate(namespace as CFString, prefix as CFString, name as CFString,
                                            .arrayOrdered, elements as CFArray)
        }
    }

    /// How long a temporary file may sit before it is a crash's leftover.
    static let staleTemporaryAge: TimeInterval = 60

    static func temporaryURL(for sidecar: URL) -> URL {
        sidecar.deletingLastPathComponent()
            .appendingPathComponent(".\(sidecar.lastPathComponent).mirume-xmp")
    }

    /// Writes `data` as the sidecar, atomically. A new sidecar never replaces
    /// a file that appeared meanwhile; an existing one is replaced only if it
    /// is still what was read (`expecting`). Returns false when it changed,
    /// so the caller merges again.
    static func replace(_ sidecar: URL, with data: Data, expecting stamp: Stamp?) throws -> Bool {
        // One name per sidecar, not a fresh one per write: a crash between the
        // write and the rename leaves a file beside the originals, and the next
        // write of this sidecar is what clears it, with no listing of the folder.
        let temporary = temporaryURL(for: sidecar)
        do {
            try data.write(to: temporary, options: .withoutOverwriting)
        } catch let error as CocoaError where error.code == .fileWriteFileExists {
            // Another writer is between its write and its rename, or one died
            // there. A live one is done in milliseconds: merge again. Only a
            // file that has sat there is taken for a leftover.
            let written = (try? temporary.resourceValues(forKeys: [.contentModificationDateKey]))?
                .contentModificationDate
            guard let written, Date().timeIntervalSince(written) > staleTemporaryAge else { return false }
            try FileManager.default.removeItem(at: temporary)
            return false
        }
        defer { try? FileManager.default.removeItem(at: temporary) }

        guard let stamp else {
            if renamex_np(temporary.path, sidecar.path, UInt32(RENAME_EXCL)) == 0 { return true }
            if errno == EEXIST { return false }
            // No exclusive rename on this volume: a hard link fails if the name exists.
            if link(temporary.path, sidecar.path) == 0 { return true }
            if errno == EEXIST { return false }
            throw CocoaError(.fileWriteUnknown)
        }
        // The check and the rename are not one step; another writer landing in
        // between loses its change. The window is the rename's microseconds,
        // not the merge's.
        guard let current = try? Data(contentsOf: sidecar),
              (try? Self.stamp(sidecar, data: current)) == stamp else { return false }
        guard rename(temporary.path, sidecar.path) == 0 else { throw CocoaError(.fileWriteUnknown) }
        return true
    }
}

private extension String {
    var nilIfEmpty: String? { isEmpty ? nil : self }
}
