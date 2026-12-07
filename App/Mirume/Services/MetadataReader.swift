import AVFoundation
import CoreMedia
import Foundation
import ImageIO
import MirumeCore
import MirumeDB

/// One named block of metadata exactly as the file states it — an ImageIO
/// property dictionary, a QuickTime key space, one track's format description.
///
/// `nonisolated` because the app target defaults to `MainActor` and these are
/// built on `MetadataReader`'s executor, off the main thread.
nonisolated struct MetadataGroup: Identifiable, Sendable, Hashable {
    let name: String
    let entries: [MetadataEntry]

    var id: String { name }
}

nonisolated struct MetadataEntry: Identifiable, Sendable, Hashable {
    /// Prettified for display — `DateTimeOriginal` reads as `Date Time Original`.
    let label: String
    /// The key the file actually uses. Kept because it is what someone
    /// cross-referencing against exiftool or a vendor spec needs, and because
    /// two groups can prettify to the same label.
    let key: String
    let value: String

    var id: String { key }
}

/// Everything a file says about itself, beyond the handful of fields Pass B
/// keeps in the library.
nonisolated struct FullMetadata: Sendable, Hashable {
    var groups: [MetadataGroup] = []
    /// Why there is nothing to show, when there is nothing to show. An empty
    /// panel with no explanation reads as a bug in the app rather than as a
    /// file that carries no EXIF.
    var failure: String?

    var isEmpty: Bool { groups.isEmpty }
}

/// Reads a file's complete metadata, on demand and once.
///
/// Deliberately *not* Pass B. Pass B reads a bounded prefix of every file in a
/// library and keeps the handful of fields the grid sorts and groups on; this
/// reads one file the user is actually looking at and keeps everything, which
/// is only affordable because it happens for one file at a time.
///
/// Cached by file *state*, not by id: the point of the cache is that arrowing
/// back to a frame costs nothing, and on a 100 Mbit NAS a re-read of a 60 MB
/// RAW's trailing metadata is a visible stall. A file whose size or
/// modification date moved is a different file and gets read again.
actor MetadataReader {
    private nonisolated struct CacheKey: Hashable, Sendable {
        let id: FileID
        let size: Int64
    }

    private var cache: [CacheKey: FullMetadata] = [:]
    /// Least recent first. A plain array because the capacity is tens of
    /// entries, not thousands, and an ordered dictionary would be more moving
    /// parts than the problem has.
    private var order: [CacheKey] = []
    private var inFlight: [CacheKey: Task<FullMetadata, Never>] = [:]

    /// Enough to cover arrowing back and forth across a run of frames, and
    /// small enough that a maker-note dump per entry cannot matter.
    private static let capacity = 48

    /// - Note: Only ever called for a file the user is looking at. Calling this
    ///   per grid cell would be exactly the per-file network read the whole
    ///   scanning design exists to avoid.
    func metadata(for item: Asset) async -> FullMetadata {
        let key = CacheKey(id: item.fileID, size: item.size)
        if let cached = cache[key] { return cached }
        // Two views can ask for the same frame at once — the grid's inspector
        // and the viewer's overlap for a moment as the viewer opens. One read.
        if let running = inFlight[key] { return await running.value }

        guard !item.isMissing else {
            return FullMetadata(failure: String(localized: "The file is not where the library last saw it."))
        }

        let url = item.url
        let kind = item.kind
        let task = Task { await Self.read(url: url, kind: kind) }
        inFlight[key] = task
        let result = await task.value
        inFlight[key] = nil

        cache[key] = result
        order.append(key)
        if order.count > Self.capacity {
            let evicted = order.removeFirst()
            cache[evicted] = nil
        }
        return result
    }

    // MARK: - Reading

    private static func read(url: URL, kind: MediaKind) async -> FullMetadata {
        switch kind {
        case .photo, .raw:
            return imageMetadata(url: url)
        case .video:
            return await videoMetadata(url: url)
        case .companion, .unsupported:
            return FullMetadata(failure: String(localized: "This kind of file carries no readable metadata."))
        }
    }

    // MARK: Stills

    private static func imageMetadata(url: URL) -> FullMetadata {
        // `ShouldCache: false` for the same reason the thumbnailer sets it:
        // ImageIO otherwise keeps the decoded image around, and nothing here
        // decodes an image at all.
        let options = [kCGImageSourceShouldCache: false] as CFDictionary
        guard let source = CGImageSourceCreateWithURL(url as CFURL, options) else {
            return FullMetadata(failure: String(localized: "The file could not be opened."))
        }
        guard let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, options) as? [String: Any] else {
            return FullMetadata(failure: String(localized: "No metadata could be read from this file."))
        }

        var scalars: [String: Any] = [:]
        var nested: [String: [String: Any]] = [:]
        for (key, value) in properties {
            if let dictionary = value as? [String: Any] {
                nested[key] = dictionary
            } else {
                scalars[key] = value
            }
        }

        // Container-level properties — frame count for a burst or a live photo,
        // the file's own type — which are not on the image itself.
        if let container = CGImageSourceCopyProperties(source, options) as? [String: Any] {
            for (key, value) in container where !(value is [String: Any]) {
                scalars[key] = value
            }
        }
        if let type = CGImageSourceGetType(source) {
            scalars["FileFormat"] = type as String
        }
        let frames = CGImageSourceGetCount(source)
        if frames > 1 { scalars["FrameCount"] = frames }

        var groups: [MetadataGroup] = []
        if let image = group(named: String(localized: "Image"), from: scalars) {
            groups.append(image)
        }
        if let gps = nested[kCGImagePropertyGPSDictionary as String],
           let location = locationGroup(from: gps) {
            groups.append(location)
        }
        for (key, dictionary) in nested {
            if let group = group(named: displayName(forDictionaryKey: key), from: dictionary) {
                groups.append(group)
            }
        }

        groups = sorted(groups)
        guard !groups.isEmpty else {
            return FullMetadata(failure: String(localized: "No metadata could be read from this file."))
        }
        return FullMetadata(groups: groups)
    }

    /// Latitude and longitude as a person reads them, alongside the raw GPS
    /// block rather than instead of it. The raw block states them as an
    /// unsigned magnitude plus a hemisphere letter in a separate key, which is
    /// correct and unreadable.
    private static func locationGroup(from gps: [String: Any]) -> MetadataGroup? {
        guard let latitude = (gps[kCGImagePropertyGPSLatitude as String] as? NSNumber)?.doubleValue,
              let longitude = (gps[kCGImagePropertyGPSLongitude as String] as? NSNumber)?.doubleValue
        else { return nil }

        let north = (gps[kCGImagePropertyGPSLatitudeRef as String] as? String)?.uppercased() != "S"
        let east = (gps[kCGImagePropertyGPSLongitudeRef as String] as? String)?.uppercased() != "W"
        let signedLatitude = north ? latitude : -latitude
        let signedLongitude = east ? longitude : -longitude

        var entries: [MetadataEntry] = [
            MetadataEntry(
                label: String(localized: "Coordinates"),
                key: "Coordinates",
                value: String(format: "%.6f, %.6f", signedLatitude, signedLongitude)
            )
        ]
        if let altitude = (gps[kCGImagePropertyGPSAltitude as String] as? NSNumber)?.doubleValue {
            let belowSeaLevel = (gps[kCGImagePropertyGPSAltitudeRef as String] as? NSNumber)?.intValue == 1
            entries.append(MetadataEntry(
                label: String(localized: "Altitude"),
                key: "Altitude",
                value: String(format: "%.1f m", belowSeaLevel ? -altitude : altitude)
            ))
        }
        return MetadataGroup(name: String(localized: "Location"), entries: entries)
    }

    // MARK: Clips

    private static func videoMetadata(url: URL) async -> FullMetadata {
        // Imprecise timing, like Pass B: the precise variant scans the whole
        // sample table, which over a network is seconds for a long clip and
        // buys a duration nobody is measuring to the frame here.
        let asset = AVURLAsset(
            url: url,
            options: [AVURLAssetPreferPreciseDurationAndTimingKey: false]
        )

        var groups: [MetadataGroup] = []

        var container: [String: Any] = [:]
        if let duration = try? await asset.load(.duration), duration.isNumeric {
            container["Duration"] = duration.seconds
        }
        if let created = try? await asset.load(.creationDate),
           let date = try? await created.load(.dateValue) {
            container["CreationDate"] = date
        }
        if let group = group(named: String(localized: "Clip"), from: container) {
            groups.append(group)
        }

        if let tracks = try? await asset.load(.tracks) {
            var videoIndex = 0
            var audioIndex = 0
            for track in tracks {
                // Synchronous on `AVAssetTrack`, unlike everything else here:
                // it is answered from the track object itself and costs no
                // load.
                let mediaType = track.mediaType
                let name: String
                switch mediaType {
                case .video:
                    videoIndex += 1
                    name = videoIndex == 1
                        ? String(localized: "Video Track")
                        : String(localized: "Video Track \(videoIndex)")
                case .audio:
                    audioIndex += 1
                    name = audioIndex == 1
                        ? String(localized: "Audio Track")
                        : String(localized: "Audio Track \(audioIndex)")
                default:
                    // Timed metadata, timecode, subtitles. Named by their own
                    // media type rather than skipped: a timecode track is the
                    // thing an editor is looking for.
                    name = prettify(mediaType.rawValue)
                }
                if let group = await trackGroup(named: name, track: track) {
                    groups.append(group)
                }
            }
        }

        if let items = try? await asset.load(.metadata), !items.isEmpty {
            groups.append(contentsOf: await metadataGroups(from: items))
        }

        guard !groups.isEmpty else {
            return FullMetadata(failure: String(localized: "No metadata could be read from this file."))
        }
        return FullMetadata(groups: groups)
    }

    private static func trackGroup(named name: String, track: AVAssetTrack) async -> MetadataGroup? {
        var values: [String: Any] = [:]

        if let size = try? await track.load(.naturalSize), size != .zero {
            values["Dimensions"] = "\(Int(size.width.rounded())) × \(Int(size.height.rounded()))"
        }
        if let rate = try? await track.load(.nominalFrameRate), rate > 0 {
            values["FrameRate"] = Double(rate)
        }
        if let bitRate = try? await track.load(.estimatedDataRate), bitRate > 0 {
            values["DataRate"] = String(
                format: "%.1f Mbit/s", Double(bitRate) / 1_000_000
            )
        }
        if let language = try? await track.load(.languageCode) {
            values["Language"] = language
        }

        if let descriptions = try? await track.load(.formatDescriptions),
           let description = descriptions.first {
            values["Codec"] = fourCC(CMFormatDescriptionGetMediaSubType(description))
            if let extensions = CMFormatDescriptionGetExtensions(description) as? [String: Any] {
                // The colour tags come through here, which is what makes this
                // panel worth opening on a log clip: the transfer function and
                // primaries are the evidence the log detector reasons from, and
                // reading them is the only way to tell a mis-tagged file from a
                // wrong guess.
                for (key, value) in extensions where !(value is [String: Any]) {
                    values[key] = value
                }
            }
            let dimensions = CMVideoFormatDescriptionGetDimensions(description)
            if dimensions.width > 0 {
                values["EncodedDimensions"] = "\(dimensions.width) × \(dimensions.height)"
            }
        }

        return group(named: name, from: values)
    }

    /// Grouped by key space, so a QuickTime `udta` atom and an iTunes tag do
    /// not end up in one undifferentiated list.
    private static func metadataGroups(from items: [AVMetadataItem]) async -> [MetadataGroup] {
        var buckets: [String: [MetadataEntry]] = [:]
        var seen: Set<String> = []

        for item in items {
            let space = item.keySpace?.rawValue ?? "common"
            let rawKey = item.key.map { String(describing: $0) }
                ?? item.identifier?.rawValue
                ?? "—"
            guard let value = await stringValue(of: item) else { continue }

            // Two atoms can carry the same key in one file; the entry id has to
            // stay unique or the list loses rows to SwiftUI's identity.
            var uniqueKey = "\(space).\(rawKey)"
            var suffix = 2
            while !seen.insert(uniqueKey).inserted {
                uniqueKey = "\(space).\(rawKey) #\(suffix)"
                suffix += 1
            }

            buckets[space, default: []].append(
                MetadataEntry(label: prettify(rawKey), key: uniqueKey, value: value)
            )
        }

        return buckets
            .map { MetadataGroup(name: prettify($0.key), entries: $0.value) }
            .sorted { $0.name < $1.name }
    }

    private static func stringValue(of item: AVMetadataItem) async -> String? {
        if let string = try? await item.load(.stringValue), !string.isEmpty {
            return truncated(string)
        }
        if let number = try? await item.load(.numberValue) {
            return format(number)
        }
        if let date = try? await item.load(.dateValue) {
            return format(date)
        }
        if let data = try? await item.load(.dataValue) {
            return String(localized: "\(data.count) bytes")
        }
        return nil
    }

    private static func fourCC(_ code: FourCharCode) -> String {
        let bytes = [
            UInt8((code >> 24) & 0xFF), UInt8((code >> 16) & 0xFF),
            UInt8((code >> 8) & 0xFF), UInt8(code & 0xFF)
        ]
        let text = String(decoding: bytes, as: UTF8.self)
        return text.allSatisfy { $0.isASCII && !$0.isNewline } ? text : String(code)
    }

    // MARK: - Shaping

    private static func group(named name: String, from values: [String: Any]) -> MetadataGroup? {
        let entries = values
            .compactMap { key, value -> MetadataEntry? in
                guard let formatted = format(value) else { return nil }
                return MetadataEntry(label: prettify(key), key: key, value: formatted)
            }
            .sorted { $0.label < $1.label }
        return entries.isEmpty ? nil : MetadataGroup(name: name, entries: entries)
    }

    /// The blocks people look for first, in the order they look for them;
    /// everything else alphabetically behind them. Maker notes go last on
    /// purpose — they are the longest and the least standardised.
    private static let groupOrder: [String] = [
        "Image", "Clip", "Video Track", "Audio Track", "EXIF", "TIFF",
        "Location", "GPS", "EXIF Aux", "IPTC"
    ]

    private static func sorted(_ groups: [MetadataGroup]) -> [MetadataGroup] {
        groups.sorted { a, b in
            let ra = rank(a.name)
            let rb = rank(b.name)
            if ra != rb { return ra < rb }
            return a.name < b.name
        }
    }

    private static func rank(_ name: String) -> Int {
        if let index = groupOrder.firstIndex(where: { name.hasPrefix($0) }) { return index }
        if name.hasPrefix("Maker") { return groupOrder.count + 1 }
        return groupOrder.count
    }

    private static func displayName(forDictionaryKey key: String) -> String {
        let stripped = key.trimmingCharacters(in: CharacterSet(charactersIn: "{}"))
        switch stripped {
        case "Exif": return "EXIF"
        case "ExifAux": return "EXIF Aux"
        case "TIFF", "GPS", "IPTC", "JFIF", "PNG", "GIF", "DNG", "CIFF", "HEICS",
             "WebP", "TGA", "OpenEXR", "8BIM":
            return stripped
        default:
            return prettify(stripped)
        }
    }

    /// `DateTimeOriginal` → `Date Time Original`, `ISOSpeedRatings` → `ISO
    /// Speed Ratings`. Runs of capitals stay together so acronyms survive.
    private static func prettify(_ key: String) -> String {
        let stripped = key.trimmingCharacters(in: CharacterSet(charactersIn: "{}"))
        var result = ""
        var previous: Character?
        for (index, character) in stripped.enumerated() {
            defer { previous = character }
            guard index > 0, let previous else {
                result.append(character)
                continue
            }
            let startsWord = character.isUppercase && !previous.isUppercase
            // The tail of an acronym running into a word: `ISOSpeed` breaks
            // before the `S`, not before the `O`.
            let endsAcronym = character.isLowercase && previous.isUppercase
                && result.count > 1 && result.dropLast().last?.isUppercase == true
            if startsWord {
                result.append(" ")
                result.append(character)
            } else if endsAcronym {
                let last = result.removeLast()
                result.append(" ")
                result.append(last)
                result.append(character)
            } else {
                result.append(character)
            }
        }
        return result
    }

    private static func format(_ value: Any) -> String? {
        switch value {
        case let string as String:
            return string.isEmpty ? nil : truncated(string)
        case let number as NSNumber:
            return format(number)
        case let date as Date:
            return format(date)
        case let data as Data:
            return String(localized: "\(data.count) bytes")
        case let array as [Any]:
            let formatted = array.prefix(16).compactMap { format($0) }
            guard !formatted.isEmpty else { return nil }
            let suffix = array.count > 16 ? ", …" : ""
            return truncated(formatted.joined(separator: ", ") + suffix)
        case let dictionary as [String: Any]:
            let formatted = dictionary
                .sorted { $0.key < $1.key }
                .compactMap { key, value in format(value).map { "\(prettify(key)): \($0)" } }
            guard !formatted.isEmpty else { return nil }
            return truncated(formatted.joined(separator: " · "))
        default:
            return truncated(String(describing: value))
        }
    }

    private static func format(_ number: NSNumber) -> String {
        // CFBoolean arrives as an NSNumber, and "1" for a flag named
        // `ContainsAlphaChannel` is a worse answer than "Yes".
        if CFGetTypeID(number) == CFBooleanGetTypeID() {
            return number.boolValue ? String(localized: "Yes") : String(localized: "No")
        }
        if number.doubleValue == number.doubleValue.rounded(),
           abs(number.doubleValue) < 1e15 {
            return String(number.int64Value)
        }
        return String(format: "%g", number.doubleValue)
    }

    private static func format(_ date: Date) -> String {
        date.formatted(date: .abbreviated, time: .standard)
    }

    /// Maker notes contain kilobyte-long arrays. A row that tall pushes every
    /// other field off the panel, and nobody is reading the 400th element.
    private static func truncated(_ text: String) -> String {
        let collapsed = text
            .replacingOccurrences(of: "\n", with: " ")
            .trimmingCharacters(in: .whitespaces)
        guard collapsed.count > 240 else { return collapsed }
        return collapsed.prefix(240) + "…"
    }
}
