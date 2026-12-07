import CoreGraphics
import Foundation
import ImageIO
import UniformTypeIdentifiers

/// Precomputed reference-image features for Match a Look so a saved reference
/// preset can be applied to any new target photo without re-running Vision
/// feature extraction on the reference image.
public struct LookMatchReferenceProfile: Sendable, Codable, Hashable {
    /// Forehead/cheek skin summary measured on the reference portrait, used by
    /// portrait skin-tone harmonization when matching onto another portrait.
    public struct SkinSummary: Sendable, Codable, Hashable {
        public var area: Float
        public var l: Float
        public var a: Float
        public var b: Float
        public var c: Float
        public var hDeg: Float

        public init(area: Float, l: Float, a: Float, b: Float, c: Float, hDeg: Float) {
            self.area = area
            self.l = l
            self.a = a
            self.b = b
            self.c = c
            self.hDeg = hDeg
        }
    }

    public var modelVersion: Int
    public var featurePrint: [Float]
    public var visualVector: [Float]
    public var skinSummary: SkinSummary?
    public var p95L: Float

    public init(
        modelVersion: Int = LookMatchModel.currentModelVersion,
        featurePrint: [Float],
        visualVector: [Float],
        skinSummary: SkinSummary?,
        p95L: Float
    ) {
        self.modelVersion = modelVersion
        self.featurePrint = featurePrint
        self.visualVector = visualVector
        self.skinSummary = skinSummary
        self.p95L = p95L
    }
}

/// One saved Match a Look reference preset in the user's library.
public struct StoredReferenceLook: Sendable, Identifiable, Hashable, Codable {
    public let id: UUID
    public var name: String
    public var take: LookMatchTakeKind
    public let createdAt: Date
    public var modelVersion: Int

    public init(
        id: UUID = UUID(),
        name: String,
        take: LookMatchTakeKind,
        createdAt: Date = Date(),
        modelVersion: Int = LookMatchModel.currentModelVersion
    ) {
        self.id = id
        self.name = name
        self.take = take
        self.createdAt = createdAt
        self.modelVersion = modelVersion
    }
}

public enum ReferenceLookStoreError: Error, Sendable, Equatable {
    case notFound(id: UUID)
    case imageEncodingFailed
}

/// Stateless, atomic-JSON store for saved Match a Look reference presets.
///
/// Mirrors `LUTStore`'s concurrency model: no shared mutable state, every
/// operation reads `index.json` fresh and commits mutations atomically.
///
/// Storage layout inside `directory`:
/// - `index.json` — tolerantly decoded array of `StoredReferenceLook` metadata
/// - `{id}.jpg` — 512 px max-edge sRGB JPEG of the reference image (used as
///   the Looks Mediathek thumbnail and as fallback input if `modelVersion`
///   ever upgrades and requires feature re-extraction)
/// - `{id}.profile.json` — Codable JSON encoding of `LookMatchReferenceProfile`
///   (~10 KB per preset for the 768-float FeaturePrint + 156-float visual vector)
public struct ReferenceLookStore: Sendable {
    public let directory: URL

    public static let folderName = "Reference Looks"

    /// `~/Library/Application Support/Mirume/Reference Looks`.
    public static var defaultDirectory: URL {
        let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask).first
            ?? URL(fileURLWithPath: NSHomeDirectory()).appending(path: "Library/Application Support")
        return base.appending(path: "Mirume/\(folderName)")
    }

    public init(directory: URL = ReferenceLookStore.defaultDirectory) {
        self.directory = directory
    }

    private var indexURL: URL { directory.appending(path: "index.json") }
    private var appliedCacheDirectory: URL { directory.appending(path: "AppliedCache") }
    private func thumbnailURL(for id: UUID) -> URL { directory.appending(path: "\(id.uuidString).jpg") }
    private func profileURL(for id: UUID) -> URL { directory.appending(path: "\(id.uuidString).profile.json") }
    private func appliedThumbnailURL(for id: UUID) -> URL { appliedCacheDirectory.appending(path: "\(id.uuidString).jpg") }
    private func appliedProfileURL(for id: UUID) -> URL { appliedCacheDirectory.appending(path: "\(id.uuidString).profile.json") }

    /// Lists all saved reference looks, sorted newest first (`createdAt`
    /// descending), then by display name.
    public func list() -> [StoredReferenceLook] {
        readIndex().sorted { lhs, rhs in
            if lhs.createdAt != rhs.createdAt {
                return lhs.createdAt > rhs.createdAt
            }
            let cmp = lhs.name.localizedStandardCompare(rhs.name)
            if cmp != .orderedSame {
                return cmp == .orderedAscending
            }
            return lhs.id.uuidString < rhs.id.uuidString
        }
    }

    /// Saves a new reference look preset, writing its 512 px sRGB JPEG and
    /// profile JSON atomically before committing the index entry.
    @discardableResult
    public func save(
        name: String,
        take: LookMatchTakeKind,
        referenceImage: CGImage,
        profile: LookMatchReferenceProfile
    ) throws -> StoredReferenceLook {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)

        let id = UUID()
        let entry = StoredReferenceLook(
            id: id,
            name: name,
            take: take,
            createdAt: Date(),
            modelVersion: profile.modelVersion
        )

        let jpegData = try Self.encodeSRGBJPEG(referenceImage, maxEdge: 512)
        try jpegData.write(to: thumbnailURL(for: id), options: [.atomic])
        try writeProfile(profile, for: id)

        var index = readIndex()
        index.append(entry)
        try writeIndex(index)
        return entry
    }

    /// Renames a saved reference look in the index.
    public func rename(_ id: UUID, to name: String) throws {
        var index = readIndex()
        guard let pos = index.firstIndex(where: { $0.id == id }) else {
            throw ReferenceLookStoreError.notFound(id: id)
        }
        index[pos].name = name
        try writeIndex(index)
    }

    /// Changes the default `LookMatchTakeKind` for a saved reference look.
    public func setTake(_ id: UUID, to take: LookMatchTakeKind) throws {
        var index = readIndex()
        guard let pos = index.firstIndex(where: { $0.id == id }) else {
            throw ReferenceLookStoreError.notFound(id: id)
        }
        index[pos].take = take
        try writeIndex(index)
    }

    /// Deletes a saved reference look from the store: commits the updated index
    /// first, then removes `{id}.jpg` and `{id}.profile.json` inside `directory`.
    public func delete(_ id: UUID) throws {
        var index = readIndex()
        guard let pos = index.firstIndex(where: { $0.id == id }) else {
            throw ReferenceLookStoreError.notFound(id: id)
        }
        index.remove(at: pos)
        try writeIndex(index)

        for file in [thumbnailURL(for: id), profileURL(for: id)] {
            if FileManager.default.fileExists(atPath: file.path) {
                try FileManager.default.removeItem(at: file)
            }
        }
    }

    /// Decodes the stored `{id}.jpg` reference thumbnail via ImageIO.
    public func thumbnail(for id: UUID) -> CGImage? {
        let url = thumbnailURL(for: id)
        guard let source = CGImageSourceCreateWithURL(url as CFURL, nil) else { return nil }
        return CGImageSourceCreateImageAtIndex(source, 0, nil)
    }

    /// Loads the stored precomputed `LookMatchReferenceProfile` for `id`.
    public func profile(for id: UUID) -> LookMatchReferenceProfile? {
        guard let data = try? Data(contentsOf: profileURL(for: id)) else { return nil }
        return try? JSONDecoder().decode(LookMatchReferenceProfile.self, from: data)
    }

    /// Replaces the stored profile for `id` and updates its `modelVersion` in
    /// `index.json` (used after transparent re-extraction on a model upgrade).
    public func updateProfile(_ profile: LookMatchReferenceProfile, for id: UUID) throws {
        var index = readIndex()
        guard let pos = index.firstIndex(where: { $0.id == id }) else {
            throw ReferenceLookStoreError.notFound(id: id)
        }
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        try writeProfile(profile, for: id)
        index[pos].modelVersion = profile.modelVersion
        try writeIndex(index)
    }

    // MARK: - Applied-match provenance cache

    /// True if a saved Reference Look with `id` currently exists in `index.json`.
    public func contains(_ id: UUID) -> Bool {
        readIndex().contains { $0.id == id }
    }

    /// Caches the reference thumbnail and profile for an applied Match a Look
    /// (`EditRecipe.LookMatchProvenance.id`) so the post-apply card and its
    /// "Save to Looks" action survive photo switches and app restarts.
    public func cacheAppliedMatch(
        id: UUID,
        referenceImage: CGImage,
        profile: LookMatchReferenceProfile
    ) throws {
        try FileManager.default.createDirectory(at: appliedCacheDirectory, withIntermediateDirectories: true)
        let jpegData = try Self.encodeSRGBJPEG(referenceImage, maxEdge: 512)
        try jpegData.write(to: appliedThumbnailURL(for: id), options: [.atomic])
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        let data = try encoder.encode(profile)
        try data.write(to: appliedProfileURL(for: id), options: [.atomic])
    }

    /// Loads the cached reference thumbnail for an applied match, falling back
    /// to a saved Reference Look's thumbnail when applied from the Looks library.
    public func cachedAppliedThumbnail(for id: UUID) -> CGImage? {
        let url = appliedThumbnailURL(for: id)
        if let source = CGImageSourceCreateWithURL(url as CFURL, nil),
           let image = CGImageSourceCreateImageAtIndex(source, 0, nil) {
            return image
        }
        return thumbnail(for: id)
    }

    /// Loads the cached `LookMatchReferenceProfile` for an applied match,
    /// falling back to a saved Reference Look's profile when present.
    public func cachedAppliedProfile(for id: UUID) -> LookMatchReferenceProfile? {
        if let data = try? Data(contentsOf: appliedProfileURL(for: id)),
           let decoded = try? JSONDecoder().decode(LookMatchReferenceProfile.self, from: data) {
            return decoded
        }
        return profile(for: id)
    }

    // MARK: - Persistence helpers

    private func writeProfile(_ profile: LookMatchReferenceProfile, for id: UUID) throws {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys]
        let data = try encoder.encode(profile)
        try data.write(to: profileURL(for: id), options: [.atomic])
    }

    /// Decodes `index.json` tolerantly: an absent file, corrupt JSON, or a
    /// single malformed entry never breaks the rest of the library.
    private func readIndex() -> [StoredReferenceLook] {
        guard let data = try? Data(contentsOf: indexURL),
              let decoded = try? JSONSerialization.jsonObject(with: data),
              let entries = decoded as? [[String: Any]]
        else { return [] }

        return entries.compactMap { entry in
            guard let idString = entry["id"] as? String,
                  let id = UUID(uuidString: idString),
                  let name = entry["name"] as? String,
                  let takeRaw = entry["take"] as? String,
                  let take = LookMatchTakeKind(rawValue: takeRaw)
            else { return nil }

            let createdAt: Date
            if let seconds = entry["createdAt"] as? Double {
                createdAt = Date(timeIntervalSince1970: seconds)
            } else if let iso = entry["createdAt"] as? String,
                      let parsed = Self.parseISO8601(iso) {
                createdAt = parsed
            } else {
                createdAt = Date(timeIntervalSince1970: 0)
            }

            let modelVersion = (entry["modelVersion"] as? Int) ?? LookMatchModel.currentModelVersion
            return StoredReferenceLook(
                id: id,
                name: name,
                take: take,
                createdAt: createdAt,
                modelVersion: modelVersion
            )
        }
    }

    private func writeIndex(_ entries: [StoredReferenceLook]) throws {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let payload: [[String: Any]] = entries.map { entry in
            [
                "id": entry.id.uuidString,
                "name": entry.name,
                "take": entry.take.rawValue,
                "createdAt": entry.createdAt.timeIntervalSince1970,
                "modelVersion": entry.modelVersion,
            ]
        }
        let data = try JSONSerialization.data(withJSONObject: payload, options: [.prettyPrinted, .sortedKeys])
        try data.write(to: indexURL, options: [.atomic])
    }

    private static func parseISO8601(_ string: String) -> Date? {
        let withFrac = ISO8601DateFormatter()
        withFrac.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        if let date = withFrac.date(from: string) { return date }
        let plain = ISO8601DateFormatter()
        plain.formatOptions = [.withInternetDateTime]
        return plain.date(from: string)
    }

    /// Downscales `cgImage` to at most `maxEdge` on its long edge, converts to
    /// 8-bit sRGB, and encodes as JPEG data via ImageIO.
    private static func encodeSRGBJPEG(_ cgImage: CGImage, maxEdge: Int, quality: Double = 0.88) throws -> Data {
        let ow = Double(max(cgImage.width, 1))
        let oh = Double(max(cgImage.height, 1))
        let scale = min(Double(maxEdge) / max(ow, oh), 1.0)
        let w = max(Int((ow * scale).rounded()), 1)
        let h = max(Int((oh * scale).rounded()), 1)

        let sRGB = CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB()
        let bitmapInfo = CGImageAlphaInfo.noneSkipLast.rawValue
        guard let ctx = CGContext(
            data: nil,
            width: w,
            height: h,
            bitsPerComponent: 8,
            bytesPerRow: 0,
            space: sRGB,
            bitmapInfo: bitmapInfo
        ) else {
            throw ReferenceLookStoreError.imageEncodingFailed
        }
        ctx.interpolationQuality = .high
        ctx.draw(cgImage, in: CGRect(x: 0, y: 0, width: w, height: h))
        guard let srgbImage = ctx.makeImage() else {
            throw ReferenceLookStoreError.imageEncodingFailed
        }

        let buffer = NSMutableData()
        guard let dest = CGImageDestinationCreateWithData(
            buffer as CFMutableData,
            UTType.jpeg.identifier as CFString,
            1,
            nil
        ) else {
            throw ReferenceLookStoreError.imageEncodingFailed
        }
        let options: [CFString: Any] = [
            kCGImageDestinationLossyCompressionQuality: quality,
        ]
        CGImageDestinationAddImage(dest, srgbImage, options as CFDictionary)
        guard CGImageDestinationFinalize(dest) else {
            throw ReferenceLookStoreError.imageEncodingFailed
        }
        return buffer as Data
    }
}
