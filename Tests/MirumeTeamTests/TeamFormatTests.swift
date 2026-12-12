import Foundation
import Testing
import MirumeCore
@testable import MirumeTeam

// MARK: - Paths

@Test func pathsAreComposedUnicode() {
    let decomposed = "Hochzeit Mu\u{0308}ller/IMG_1.CR3"
    let composed = "Hochzeit M\u{00FC}ller/IMG_1.CR3"
    #expect(TeamPath.canonical(posixRelative: decomposed) == composed)
    #expect(TeamPath.canonical(posixRelative: composed) == composed)
}

@Test func pathsUseOneSeparatorAndNoEmptyOrDotComponents() {
    #expect(TeamPath.canonical(posixRelative: "/a//b/c.jpg/") == "a/b/c.jpg")
    #expect(TeamPath.canonical(posixRelative: "a/../b.jpg") == nil)
    #expect(TeamPath.canonical(posixRelative: "./b.jpg") == nil)
    #expect(TeamPath.canonical(posixRelative: "") == nil)
    // A Windows client splits at its own separator and hands components over.
    #expect(TeamPath.canonical(components: "Kunden\\2026\\IMG.ARW".split(separator: "\\")) == "Kunden/2026/IMG.ARW")
}

@Test func smbPrivateUseCharactersAreMappedBack() {
    // What a Mac or Samba writes for "Take 1: Wide?.mov" over SMB.
    let mapped = "Take 1\u{F022} Wide\u{F025}.mov"
    #expect(TeamPath.canonical(posixRelative: mapped) == "Take 1: Wide?.mov")
    #expect(TeamPath.canonical(posixRelative: "a\u{F021}b\u{F027}c\u{F020}") == "a*b|c\"")
    #expect(TeamPath.canonical(posixRelative: "name\u{F029}") == "name.")
}

@Test func relativePathsMatchAcrossNormalisation() {
    let root = "/Volumes/Media/Kunden"
    #expect(TeamPath.relative("/Volumes/Media/Kunden/2026/IMG.ARW", under: root) == "2026/IMG.ARW")
    #expect(TeamPath.relative("/Volumes/Media/Kunden", under: root) == nil)
    #expect(TeamPath.relative("/Volumes/Media/Kundenarchiv/IMG.ARW", under: root) == nil)
    #expect(TeamPath.relative("/Volumes/Media/Mu\u{0308}ller/x.jpg", under: "/Volumes/Media/M\u{00FC}ller") == "x.jpg")
}

@Test func anchorsPointAcrossTheShareButNotAcrossShares() {
    let team = "/Volumes/Media/.mirume-team"
    #expect(TeamPath.anchor(of: "/Volumes/Media/Kunden", from: team) == "../Kunden")
    #expect(TeamPath.anchor(of: "/Volumes/Media/Archiv/2025", from: team) == "../Archiv/2025")
    #expect(TeamPath.anchor(of: "/Volumes/Other/Kunden", from: team) == nil)
    // Another Mac mounts the same share under another name.
    #expect(TeamPath.resolve(anchor: "../Kunden", from: "/Volumes/Media-1/.mirume-team") == "/Volumes/Media-1/Kunden")
    #expect(TeamPath.resolve(anchor: "/etc", from: team) == nil)
}

// MARK: - Clock

@Test func stampsSortAsTextTheWayTheySortAsValues() {
    let a = TeamDeviceID(rawValue: "d-a"), b = TeamDeviceID(rawValue: "d-b")
    let stamps = [
        TeamStamp(wallMilliseconds: 1_765_540_000_123, counter: 0, device: b),
        TeamStamp(wallMilliseconds: 1_765_540_000_123, counter: 1, device: a),
        TeamStamp(wallMilliseconds: 1_765_540_000_124, counter: 0, device: a),
        TeamStamp(wallMilliseconds: 99, counter: 0xFFFF, device: a),
    ]
    #expect(stamps.sorted().map(\.description) == stamps.map(\.description).sorted())
    for stamp in stamps { #expect(TeamStamp(stamp.description) == stamp) }
}

@Test func theClockOrdersAfterWhatItHearsEvenWhenBehind() {
    var clock = TeamClock(device: TeamDeviceID(rawValue: "d-slow"))
    let now = Date(timeIntervalSince1970: 1000)
    let first = clock.tick(now: now)
    let second = clock.tick(now: now)
    #expect(first < second, "two changes in one millisecond still order")

    // A colleague's clock runs a minute ahead.
    let ahead = TeamStamp(wallMilliseconds: 1_060_000, counter: 3, device: TeamDeviceID(rawValue: "d-fast"))
    clock.receive(ahead, now: now)
    let next = clock.tick(now: now)
    #expect(next > ahead, "a change made after hearing of another sorts after it")
}

// MARK: - Operations

@Test func operationsRoundTripThroughTheWireFormat() throws {
    let file = TeamFileRef(root: TeamRootID(rawValue: "r-1"), path: "2026/Hochzeit Müller/A7S_0412.ARW",
                           size: 25_165_824, hash: "v2:9c1e")
    let stamp = TeamStamp(wallMilliseconds: 1_765_540_000_123, device: TeamDeviceID(rawValue: "d-1"))
    var recipe = EditRecipe()
    var exposure = EditRecipe.Exposure(); exposure.exposure = 0.7; recipe.exposure = exposure
    let fields: [(TeamFileRef?, String, TeamValue?)] = [
        (file, TeamField.rating, .object(["stars": .int(4), "rejected": .bool(false)])),
        (file, TeamField.label, .string("Red")), (file, TeamField.label, nil),
        (file, TeamField.note, .string("**selects**")),
        (file, TeamField.tag("Hawaii"), .string("Hawaii")), (file, TeamField.tag("Hawaii"), nil),
        (file, TeamField.recipe("exposure"), try TeamValue(encoding: recipe.normalized)["exposure"]),
        (file, TeamField.copy("C-1", TeamField.bin), .int(1_765_540_000_000)),
        (nil, TeamField.album("A-1"), .object(["name": .string("Hochzeit"), "at": .int(1)])),
    ]
    for (file, field, value) in fields {
        let operation = TeamOperation(stamp: stamp, author: "Anna", file: file, field: field, value: value)
        let line = try operation.encodedLine()
        #expect(!line.contains(0x0A), "one operation is one line")
        #expect(try TeamOperation.decode(line: line) == operation)
    }
    // A cleared field is an explicit null, not a missing key.
    let cleared = TeamOperation(stamp: stamp, author: "", file: file, field: TeamField.note, value: nil)
    #expect(String(decoding: try cleared.encodedLine(), as: UTF8.self).contains(#""value":null"#))
}

@Test func fieldsKeepTagsCopiesAndToolsApart() {
    #expect(TeamField.tag(" Hawaii ") == TeamField.tag("hawaii"))
    #expect(TeamField.tag("a") != TeamField.tag("b"))
    #expect(TeamField.recipe("exposure") != TeamField.recipe("whiteBalance"))
    let copyField = TeamField.copy("C-1", TeamField.recipe("exposure"))
    #expect(TeamField.splitCopyField(copyField)?.copy == "C-1")
    #expect(TeamField.splitCopyField(copyField)?.field == "recipe:exposure")
    #expect(TeamField.splitCopyField(TeamField.copy("C-1")) == nil, "a copy's existence is not one of its fields")
}

@Test func theLUTsAnEditNamesAreFoundWhereverTheySit() throws {
    var recipe = EditRecipe()
    recipe.luts = [EditRecipe.LUT(digest: "abc", name: "Kodak")]
    let parts = try TeamValue(encoding: recipe.normalized)
    let stamp = TeamStamp(wallMilliseconds: 1, device: TeamDeviceID(rawValue: "d-1"))
    let part = TeamOperation(stamp: stamp, author: "", file: nil, field: TeamField.recipe("luts"), value: parts["luts"])
    #expect(part.namedLUTs.map(\.digest) == ["abc"])
    let style = TeamOperation(stamp: stamp, author: "", file: nil, field: TeamField.style("S"),
                              value: .object(["recipe": parts]))
    #expect(style.namedLUTs.map(\.name) == ["Kodak"])
}

@Test func aNewerOperationIsRefusedNotGuessedAt() throws {
    let future = #"{"v":2,"t":"0000000000000001-0000-d-x","by":"","file":{"root":"r","path":"a"},"field":"rating","value":null}"#
    #expect(throws: TeamOperation.DecodingFailure.unsupportedVersion(2)) {
        try TeamOperation.decode(line: Data(future.utf8))
    }
}

@Test func presenceRoundTripsAndLapses() throws {
    let now = Date(timeIntervalSince1970: 1_765_540_000)
    let presence = TeamPresence(device: TeamDeviceID(rawValue: "d-1"), author: "Anna",
                                items: [TeamPresence.Item(root: TeamRootID(rawValue: "r"), path: "Trip/a.ARW")],
                                heartbeatAt: now)
    let decoded = try JSONDecoder().decode(TeamPresence.self, from: try JSONEncoder().encode(presence))
    #expect(decoded == presence)
    #expect(!presence.isLapsed(now: now.addingTimeInterval(60)))
    #expect(presence.isLapsed(now: now.addingTimeInterval(TeamPresence.lapse + 1)))
    #expect(presence.items[0].matches(TeamPresence.Item(root: TeamRootID(rawValue: "r"), path: "trip/A.arw")))
}

@Test func contentHashesTravelAsV2HexOnly() {
    let key = ContentKey(algorithm: .sampledHeadTailV2, digest: Data([0x9c, 0x1e, 0x00, 0xff]))
    let text = TeamFileRef.hashText(key)
    #expect(text == "v2:9c1e00ff")
    #expect(TeamFileRef(root: TeamRootID(rawValue: "r"), path: "a", hash: text).contentKey == key)
    #expect(TeamFileRef.hashText(ContentKey(algorithm: .sampled64KiBv1, digest: Data([1]))) == nil)
}

// MARK: - The folder

private func withTeamFolder(_ body: (URL) throws -> Void) throws {
    let dir = FileManager.default.temporaryDirectory
        .appending(path: "mirume-team-tests-\(UUID().uuidString)", directoryHint: .isDirectory)
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: dir) }
    try body(dir)
}

@Test func aTeamIsCreatedOnceAndOpenedFromEitherFolder() throws {
    try withTeamFolder { share in
        let (folder, manifest) = try TeamFolder.create(in: share, name: "Studio")
        #expect(folder.url.lastPathComponent == ".mirume-team")
        #expect(throws: TeamFolder.Failure.alreadyExists) { try TeamFolder.create(in: share, name: "Again") }
        #expect(try TeamFolder.open(at: share).1 == manifest)
        #expect(try TeamFolder.open(at: folder.url).1 == manifest)
        let elsewhere = share.appending(path: "Kunden", directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: elsewhere, withIntermediateDirectories: true)
        #expect(throws: TeamFolder.Failure.notATeam) { try TeamFolder.open(at: elsewhere) }
    }
}

@Test func segmentsAppendInOrderAndAreReadBackWhole() throws {
    try withTeamFolder { share in
        let (folder, _) = try TeamFolder.create(in: share, name: "Studio")
        let anna = TeamDeviceID(rawValue: "d-anna")
        var clock = TeamClock(device: anna)
        let file = TeamFileRef(root: TeamRootID(rawValue: "r-1"), path: "a.jpg")
        let ops = (0..<5).map { stars in
            TeamOperation(stamp: clock.tick(now: Date()), author: "Anna", file: file,
                          field: TeamField.rating, value: .object(["stars": .int(Int64(stars))]))
        }
        #expect(try folder.appendSegments(Array(ops[0..<2]), device: anna) == [1])
        #expect(try folder.appendSegments(Array(ops[2...]), device: anna) == [2])
        #expect(try folder.segmentNumbers(of: anna) == [1, 2])
        #expect(try folder.segmentNumbers(of: anna, after: 1) == [2])
        #expect(try folder.readSegment(of: anna, number: 2).operations == Array(ops[2...]))
        #expect(try folder.journalDevices() == [anna])

        // No temporary files left behind, and none counted as segments.
        let names = try FileManager.default.contentsOfDirectory(atPath: folder.journalDirectory(anna).path)
        #expect(names.sorted() == ["0000000001.jsonl", "0000000002.jsonl"])
    }
}

@Test func aLargePublishIsSplitIntoSegments() throws {
    try withTeamFolder { share in
        let (folder, _) = try TeamFolder.create(in: share, name: "Studio")
        let device = TeamDeviceID(rawValue: "d-1")
        var clock = TeamClock(device: device)
        let ops = (0..<(TeamFolder.segmentCapacity + 10)).map { index in
            TeamOperation(stamp: clock.tick(now: Date()), author: "", file: TeamFileRef(root: TeamRootID(rawValue: "r"), path: "\(index).jpg"),
                          field: TeamField.label, value: .string("Red"))
        }
        #expect(try folder.appendSegments(ops, device: device) == [1, 2])
        #expect(try folder.readSegment(of: device, number: 2).operations.count == 10)
    }
}

@Test func unreadableLinesAreSkippedAndCounted() throws {
    try withTeamFolder { share in
        let (folder, _) = try TeamFolder.create(in: share, name: "Studio")
        let device = TeamDeviceID(rawValue: "d-1")
        var clock = TeamClock(device: device)
        let good = TeamOperation(stamp: clock.tick(now: Date()), author: "", file: TeamFileRef(root: TeamRootID(rawValue: "r"), path: "a"),
                                 field: TeamField.label, value: nil)
        try folder.appendSegments([good], device: device)
        let url = folder.journalDirectory(device).appending(path: "0000000002.jsonl")
        var data = try good.encodedLine()
        data.append(contentsOf: Array("\n{\"v\":9}\n".utf8))
        try data.write(to: url)
        let read = try folder.readSegment(of: device, number: 2)
        #expect(read.operations == [good])
        #expect(read.skippedLines == 1)
    }
}

@Test func rootsDevicesAndClaimsRoundTrip() throws {
    try withTeamFolder { share in
        let (folder, _) = try TeamFolder.create(in: share, name: "Studio")
        let root = TeamRootRecord(name: "Kunden", anchor: "../Kunden", createdBy: "Anna", createdAt: Date(timeIntervalSince1970: 10))
        try folder.addRoot(root)
        #expect(try folder.roots() == [root])

        let device = TeamDeviceRecord(id: TeamDeviceID(rawValue: "d-1"), author: "Anna", platform: "macOS",
                                      app: "Mirume 0.1.2", lastSeen: Date(timeIntervalSince1970: 20))
        try folder.writeDevice(device)
        try folder.writeDevice(device)
        #expect(try folder.devices() == [device])

        let claim = TeamClaim(root: root.id, folder: "2026/Hochzeit", device: device.id, author: "Anna",
                              startedAt: Date(timeIntervalSince1970: 30), heartbeatAt: Date(timeIntervalSince1970: 30))
        try folder.writeClaim(claim)
        #expect(try folder.claim(root: root.id, folder: "2026/hochzeit") == claim, "one claim per folder, whatever its case")
        #expect(claim.covers(root: root.id, path: "2026/Hochzeit/IMG.ARW"))
        #expect(!claim.covers(root: root.id, path: "2026/Hochzeitsfeier/IMG.ARW"))

        // Someone else's release leaves it; the holder's removes it.
        try folder.releaseClaim(root: root.id, folder: claim.folder, device: TeamDeviceID(rawValue: "d-2"))
        #expect(try folder.claims().count == 1)
        try folder.releaseClaim(root: root.id, folder: claim.folder, device: device.id)
        #expect(try folder.claims().isEmpty)
    }
}
