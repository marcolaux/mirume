import CryptoKit
import Foundation
import MirumeCore

/// The shared `.mirume-team` folder on the NAS: its layout, and every read
/// and write of it (docs/TEAM-SYNC.md).
///
/// No database, no UI, Core only — the piece a cross-platform client
/// reimplements first, so the format is defined by what this type writes.
///
/// The rule that keeps SMB from corrupting anything: **no file here is
/// written by two devices.** A device writes its own journal directory, its
/// own device and editing files and the claims it holds; `team.json` and `roots/` are
/// created once and never rewritten. Every write goes to a hidden temporary
/// name first and is renamed into place, so a reader never sees half a file.
public struct TeamFolder: Sendable {
    public static let folderName = ".mirume-team"
    public static let formatVersion = 1

    /// The `.mirume-team` directory itself.
    public let url: URL

    public init(url: URL) {
        self.url = url
    }

    public enum Failure: Error, Equatable, Sendable {
        /// The folder picked holds no team.
        case notATeam
        /// Written by a newer Mirume than this one.
        case newerFormat(Int)
        /// A team already lives in the folder picked to create one.
        case alreadyExists
        case unreadable(String)
    }

    // MARK: - Creating and opening

    /// Creates a team in `parent` (a folder on the shared drive). Refuses a
    /// folder that already holds one: that is a join, not a create.
    public static func create(in parent: URL, name: String, now: Date = Date()) throws -> (TeamFolder, TeamManifest) {
        let url = parent.appending(path: folderName, directoryHint: .isDirectory)
        let fm = FileManager.default
        if fm.fileExists(atPath: url.appending(path: "team.json").path) { throw Failure.alreadyExists }
        try fm.createDirectory(at: url, withIntermediateDirectories: true)
        let folder = TeamFolder(url: url)
        for sub in ["roots", "devices", "journal", "claims", "luts"] {
            try fm.createDirectory(at: url.appending(path: sub, directoryHint: .isDirectory),
                                   withIntermediateDirectories: true)
        }
        let manifest = TeamManifest(id: "t-" + UUID().uuidString.lowercased(), name: name, createdAt: now)
        try folder.writeAtomically(try Self.encoder.encode(manifest), to: url.appending(path: "team.json"))
        return (folder, manifest)
    }

    /// Opens the team at `url`: the `.mirume-team` folder, or the folder that
    /// holds it — the user may pick either.
    public static func open(at url: URL) throws -> (TeamFolder, TeamManifest) {
        let candidates = url.lastPathComponent == folderName
            ? [url]
            : [url.appending(path: folderName, directoryHint: .isDirectory), url]
        for candidate in candidates {
            let manifestURL = candidate.appending(path: "team.json")
            guard let data = try? Data(contentsOf: manifestURL) else { continue }
            let manifest: TeamManifest
            do {
                manifest = try JSONDecoder().decode(TeamManifest.self, from: data)
            } catch {
                throw Failure.unreadable(manifestURL.path)
            }
            guard manifest.version <= formatVersion else { throw Failure.newerFormat(manifest.version) }
            return (TeamFolder(url: candidate), manifest)
        }
        throw Failure.notATeam
    }

    /// Whether the folder is reachable now — a NAS asleep or unmounted is not
    /// an error, it is "offline", and the outbox waits.
    public var isReachable: Bool {
        FileManager.default.fileExists(atPath: url.appending(path: "team.json").path)
    }

    public func manifest() throws -> TeamManifest {
        try JSONDecoder().decode(TeamManifest.self, from: Data(contentsOf: url.appending(path: "team.json")))
    }

    // MARK: - Roots

    public func roots() throws -> [TeamRootRecord] {
        try readAll(in: "roots", as: TeamRootRecord.self)
            .filter { $0.version <= Self.formatVersion }
            .sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
    }

    /// Adds a shared folder. Ids are minted, so two devices never write the
    /// same root file.
    public func addRoot(_ root: TeamRootRecord) throws {
        try ensureDirectory("roots")
        try writeAtomically(try Self.encoder.encode(root),
                            to: url.appending(path: "roots/\(root.id.rawValue).json"))
    }

    // MARK: - Devices

    public func writeDevice(_ device: TeamDeviceRecord) throws {
        try ensureDirectory("devices")
        try writeAtomically(try Self.encoder.encode(device),
                            to: url.appending(path: "devices/\(device.id.rawValue).json"))
    }

    public func devices() throws -> [TeamDeviceRecord] {
        try readAll(in: "devices", as: TeamDeviceRecord.self)
            .sorted { $0.author.localizedStandardCompare($1.author) == .orderedAscending }
    }

    // MARK: - Journal

    /// Most operations one segment holds. A first publish of a large library
    /// is split, so no single file is huge to rewrite or read.
    public static let segmentCapacity = 2000

    /// The devices with a journal directory, this one included.
    public func journalDevices() throws -> [TeamDeviceID] {
        let dir = url.appending(path: "journal", directoryHint: .isDirectory)
        guard FileManager.default.fileExists(atPath: dir.path) else { return [] }
        return try FileManager.default.contentsOfDirectory(atPath: dir.path)
            .filter { !$0.hasPrefix(".") }
            .sorted()
            .map { TeamDeviceID(rawValue: $0) }
    }

    /// The device's segment numbers above `after`, ascending.
    public func segmentNumbers(of device: TeamDeviceID, after: Int = 0) throws -> [Int] {
        let dir = journalDirectory(device)
        guard FileManager.default.fileExists(atPath: dir.path) else { return [] }
        return try FileManager.default.contentsOfDirectory(atPath: dir.path)
            .compactMap(Self.segmentNumber(fromName:))
            .filter { $0 > after }
            .sorted()
    }

    /// Writes `operations` as new segments of `device`'s journal, after its
    /// last one. Returns the numbers written. Only ever called by `device`
    /// itself — the single writer of its directory.
    @discardableResult
    public func appendSegments(_ operations: [TeamOperation], device: TeamDeviceID) throws -> [Int] {
        guard !operations.isEmpty else { return [] }
        let dir = journalDirectory(device)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        var next = (try segmentNumbers(of: device).last ?? 0) + 1
        var written: [Int] = []
        var start = 0
        while start < operations.count {
            let chunk = operations[start..<min(start + Self.segmentCapacity, operations.count)]
            var data = Data()
            for operation in chunk {
                data.append(try operation.encodedLine())
                data.append(0x0A)
            }
            let target = dir.appending(path: Self.segmentName(next))
            // Never over an existing segment: a reader may have it half read.
            guard !FileManager.default.fileExists(atPath: target.path) else {
                next += 1
                continue
            }
            try writeAtomically(data, to: target)
            written.append(next)
            next += 1
            start += Self.segmentCapacity
        }
        return written
    }

    public struct SegmentContents: Sendable {
        public var operations: [TeamOperation]
        /// Lines this version cannot read: a newer format or an operation it
        /// does not know. Skipped, counted, never guessed at.
        public var skippedLines: Int
    }

    public func readSegment(of device: TeamDeviceID, number: Int) throws -> SegmentContents {
        let data = try Data(contentsOf: journalDirectory(device).appending(path: Self.segmentName(number)))
        var operations: [TeamOperation] = []
        var skipped = 0
        for line in data.split(separator: 0x0A, omittingEmptySubsequences: true) {
            do {
                operations.append(try TeamOperation.decode(line: Data(line)))
            } catch {
                skipped += 1
            }
        }
        return SegmentContents(operations: operations, skippedLines: skipped)
    }

    // MARK: - Claims

    /// The claim's file name: fixed per folder, so everyone writing a claim
    /// for one folder writes the same file and a reader finds it by name.
    public static func claimName(root: TeamRootID, folder: String) -> String {
        let digest = SHA256.hash(data: Data((root.rawValue + "\n" + TeamPath.foldKey(folder)).utf8))
        return "c-" + digest.prefix(12).map { String(format: "%02x", $0) }.joined() + ".json"
    }

    public func claims() throws -> [TeamClaim] {
        try readAll(in: "claims", as: TeamClaim.self)
    }

    public func claim(root: TeamRootID, folder: String) throws -> TeamClaim? {
        let file = url.appending(path: "claims/" + Self.claimName(root: root, folder: folder))
        guard let data = try? Data(contentsOf: file) else { return nil }
        return try? JSONDecoder().decode(TeamClaim.self, from: data)
    }

    /// Writes (or refreshes) a claim. The caller has checked that nobody else
    /// holds it, or is taking it over on the user's word.
    public func writeClaim(_ claim: TeamClaim) throws {
        try ensureDirectory("claims")
        try writeAtomically(try Self.encoder.encode(claim),
                            to: url.appending(path: "claims/" + Self.claimName(root: claim.root, folder: claim.folder)))
    }

    /// Ends a claim, only when `device` still holds it: a colleague who took
    /// the review over keeps it.
    public func releaseClaim(root: TeamRootID, folder: String, device: TeamDeviceID) throws {
        guard let current = try claim(root: root, folder: folder), current.device == device else { return }
        try FileManager.default.removeItem(at: url.appending(path: "claims/" + Self.claimName(root: root, folder: folder)))
    }

    // MARK: - Editing presence

    /// What this device has open in Develop now: `editing/<device>.json`,
    /// written only by that device. An empty list when nothing is open —
    /// the file stays, so leaving the editor is one rename, like the rest.
    public func writePresence(_ presence: TeamPresence) throws {
        try ensureDirectory("editing")
        try writeAtomically(try Self.encoder.encode(presence),
                            to: url.appending(path: "editing/\(presence.device.rawValue).json"))
    }

    public func presences() throws -> [TeamPresence] {
        try readAll(in: "editing", as: TeamPresence.self)
    }

    // MARK: - LUTs

    public func lutURL(digest: String) -> URL {
        url.appending(path: "luts/\(digest).cube")
    }

    public func hasLUT(digest: String) -> Bool {
        FileManager.default.fileExists(atPath: lutURL(digest: digest).path)
    }

    /// Shares a LUT an edit names. Content-addressed, so a file already there
    /// is the same file and is left alone.
    public func putLUT(from source: URL, digest: String) throws {
        guard !hasLUT(digest: digest) else { return }
        try ensureDirectory("luts")
        try writeAtomically(try Data(contentsOf: source), to: lutURL(digest: digest))
    }

    // MARK: - Plumbing

    static let encoder: JSONEncoder = {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .prettyPrinted, .withoutEscapingSlashes]
        return encoder
    }()

    static func segmentName(_ number: Int) -> String {
        let digits = String(number)
        return String(repeating: "0", count: max(0, 10 - digits.count)) + digits + ".jsonl"
    }

    static func segmentNumber(fromName name: String) -> Int? {
        guard name.hasSuffix(".jsonl"), !name.hasPrefix(".") else { return nil }
        let stem = name.dropLast(6)
        guard stem.count == 10, stem.allSatisfy(\.isASCII), stem.allSatisfy(\.isNumber) else { return nil }
        return Int(stem)
    }

    func journalDirectory(_ device: TeamDeviceID) -> URL {
        url.appending(path: "journal/\(device.rawValue)", directoryHint: .isDirectory)
    }

    private func ensureDirectory(_ name: String) throws {
        try FileManager.default.createDirectory(at: url.appending(path: name, directoryHint: .isDirectory),
                                                withIntermediateDirectories: true)
    }

    /// Hidden temporary name in the same directory, then a rename: the file
    /// appears whole or not at all.
    func writeAtomically(_ data: Data, to target: URL) throws {
        let temp = target.deletingLastPathComponent()
            .appending(path: ".\(target.lastPathComponent).\(UUID().uuidString).tmp")
        try data.write(to: temp)
        do {
            if FileManager.default.fileExists(atPath: target.path) {
                _ = try FileManager.default.replaceItemAt(target, withItemAt: temp)
            } else {
                try FileManager.default.moveItem(at: temp, to: target)
            }
        } catch {
            try? FileManager.default.removeItem(at: temp)
            throw error
        }
    }

    private func readAll<T: Decodable>(in directory: String, as type: T.Type) throws -> [T] {
        let dir = url.appending(path: directory, directoryHint: .isDirectory)
        guard FileManager.default.fileExists(atPath: dir.path) else { return [] }
        let decoder = JSONDecoder()
        return try FileManager.default.contentsOfDirectory(atPath: dir.path)
            .filter { $0.hasSuffix(".json") && !$0.hasPrefix(".") }
            .sorted()
            .compactMap { name in
                guard let data = try? Data(contentsOf: dir.appending(path: name)) else { return nil }
                return try? decoder.decode(T.self, from: data)
            }
    }
}

// MARK: - Records

/// `team.json`.
public struct TeamManifest: Sendable, Hashable, Codable {
    public var version: Int
    public var id: String
    public var name: String
    public var createdAt: Date

    public init(id: String, name: String, createdAt: Date) {
        self.version = TeamFolder.formatVersion
        self.id = id
        self.name = name
        self.createdAt = createdAt.wholeMilliseconds
    }

    private enum CodingKeys: String, CodingKey { case version = "v", id, name, createdAt }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        version = try c.decode(Int.self, forKey: .version)
        id = try c.decode(String.self, forKey: .id)
        name = try c.decodeIfPresent(String.self, forKey: .name) ?? ""
        createdAt = Date(timeIntervalSince1970: Double(try c.decodeIfPresent(Int64.self, forKey: .createdAt) ?? 0) / 1000)
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(version, forKey: .version)
        try c.encode(id, forKey: .id)
        try c.encode(name, forKey: .name)
        try c.encode(Int64((createdAt.timeIntervalSince1970 * 1000).rounded()), forKey: .createdAt)
    }
}

/// `roots/<id>.json`: one shared folder.
public struct TeamRootRecord: Sendable, Hashable, Codable {
    public var version: Int
    public var id: TeamRootID
    public var name: String
    /// The root relative to the `.mirume-team` folder ("../Kunden") when the
    /// two are on one share: every device reaching the team reaches the root.
    public var anchor: String?
    /// Immich's server-side path for a root inside Immich's media folder or
    /// an external library ("/data"): a device's Immich path mapping places it.
    public var immichServerPath: String?
    public var createdBy: String
    public var createdAt: Date

    public init(id: TeamRootID = .mint(), name: String, anchor: String?, immichServerPath: String? = nil,
                createdBy: String, createdAt: Date) {
        self.version = TeamFolder.formatVersion
        self.id = id
        self.name = name
        self.anchor = anchor
        self.immichServerPath = immichServerPath
        self.createdBy = createdBy
        self.createdAt = createdAt.wholeMilliseconds
    }

    private enum CodingKeys: String, CodingKey {
        case version = "v", id, name, anchor, immichServerPath, createdBy = "by", createdAt
    }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        version = try c.decode(Int.self, forKey: .version)
        id = try c.decode(TeamRootID.self, forKey: .id)
        name = try c.decode(String.self, forKey: .name)
        anchor = try c.decodeIfPresent(String.self, forKey: .anchor)
        immichServerPath = try c.decodeIfPresent(String.self, forKey: .immichServerPath)
        createdBy = try c.decodeIfPresent(String.self, forKey: .createdBy) ?? ""
        createdAt = Date(timeIntervalSince1970: Double(try c.decodeIfPresent(Int64.self, forKey: .createdAt) ?? 0) / 1000)
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(version, forKey: .version)
        try c.encode(id, forKey: .id)
        try c.encode(name, forKey: .name)
        try c.encodeIfPresent(anchor, forKey: .anchor)
        try c.encodeIfPresent(immichServerPath, forKey: .immichServerPath)
        try c.encode(createdBy, forKey: .createdBy)
        try c.encode(Int64((createdAt.timeIntervalSince1970 * 1000).rounded()), forKey: .createdAt)
    }
}

/// `devices/<id>.json`: who a device belongs to and when it last synced.
public struct TeamDeviceRecord: Sendable, Hashable, Codable {
    public var id: TeamDeviceID
    public var author: String
    /// "macOS 27.2", later "Windows 11" — so a team can see who runs what.
    public var platform: String
    public var app: String
    public var lastSeen: Date

    public init(id: TeamDeviceID, author: String, platform: String, app: String, lastSeen: Date) {
        self.id = id
        self.author = author
        self.platform = platform
        self.app = app
        self.lastSeen = lastSeen.wholeMilliseconds
    }

    private enum CodingKeys: String, CodingKey { case version = "v", id, author = "by", platform, app, lastSeen }

    public init(from decoder: any Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(TeamDeviceID.self, forKey: .id)
        author = try c.decodeIfPresent(String.self, forKey: .author) ?? ""
        platform = try c.decodeIfPresent(String.self, forKey: .platform) ?? ""
        app = try c.decodeIfPresent(String.self, forKey: .app) ?? ""
        lastSeen = Date(timeIntervalSince1970: Double(try c.decodeIfPresent(Int64.self, forKey: .lastSeen) ?? 0) / 1000)
    }

    public func encode(to encoder: any Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(1, forKey: .version)
        try c.encode(id, forKey: .id)
        try c.encode(author, forKey: .author)
        try c.encode(platform, forKey: .platform)
        try c.encode(app, forKey: .app)
        try c.encode(Int64((lastSeen.timeIntervalSince1970 * 1000).rounded()), forKey: .lastSeen)
    }
}
