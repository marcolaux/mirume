import Foundation
import Testing
import MirumeCore
import MirumeDB
@testable import MirumeCoordinator

// MARK: - Fixtures

private func tempStore() -> (SessionSnapshotStore, URL) {
    let directory = FileManager.default.temporaryDirectory
        .appending(path: "SessionSnapshotTests-\(UUID().uuidString)", directoryHint: .isDirectory)
    // The store creates the folder itself; nothing is made here.
    return (SessionSnapshotStore(directory: directory), directory)
}

private let allRows: [SidebarSnapshotRow] = [
    .allMedia,
    .root(RootID()),
    .folder(FolderScope(rootID: RootID(), relativePath: "100CANON/Day 1")),
    .album(AlbumID()),
    .immichAlbum("b6a1c0de-immich-album"),
    .camera("ILCE-7RM5"),
    .unknownCamera,
    .missing,
    .card(VolumeID(rawValue: "6F1A-22B0")),
    .localBin,
    .immichBin,
]

private func sampleSession() -> SessionSnapshot {
    let japan = "/Users/someone/Projects/Trip 2026.mirume"
    let a = AssetID(FileID())
    let b = AssetID(FileID())
    let copy = AssetID(FileID(), copy: VirtualCopyID())
    let layout = Data(#"{"schemaVersion":1,"tree":{"leaf":"t1"}}"#.utf8)

    // Front window: Japan, a folder, viewer open confined to a selection.
    let front = WindowSnapshot(
        projectPath: japan,
        projectBookmark: Data([0xB0, 0x0C]),
        frame: WindowFrameRect(x: 120, y: 80, width: 1400, height: 900),
        sidebarVisible: false,
        inspectorVisible: true,
        inspectorMode: "edit",
        gridCellWidth: 240,
        sidebarSelection: [.folder(FolderScope(rootID: RootID(), relativePath: "DCIM"))],
        filter: GridFilter(rating: .atLeast(3), kinds: [.raw], filenameSearch: "DSC", missing: .excluded),
        sort: .filename(ascending: false),
        scrollAnchor: a,
        selection: [a, b, copy],
        viewerAssetID: b,
        viewerRestriction: [a, b, copy],
        workspaceLayoutData: layout
    )
    // Second window on the same project: different scope, grid only.
    let sameProject = WindowSnapshot(
        projectPath: japan,
        frame: WindowFrameRect(x: 40, y: 40, width: 1000, height: 700),
        isMiniaturized: true,
        sidebarSelection: [.camera("X100VI"), .unknownCamera],
        sort: .size(ascending: true),
        scrollAnchor: copy,
        selection: [copy]
    )
    // Back window: another project, every sidebar row kind, full screen.
    let other = WindowSnapshot(
        projectPath: "/Users/someone/Library/Application Support/Mirume Debug/Untitled.mirume",
        frame: WindowFrameRect(x: -1920, y: 0, width: 1920, height: 1080),
        isFullScreen: true,
        inspectorMode: "info",
        sidebarSelection: allRows
    )
    return SessionSnapshot(windows: [front, sameProject, other], activeWindowIndex: 1)
}

// MARK: - Codable

@Test func sessionSnapshotRoundTripsThroughJSON() throws {
    let session = sampleSession()
    let data = try JSONEncoder().encode(session)
    let decoded = try JSONDecoder().decode(SessionSnapshot.self, from: data)

    #expect(decoded == session)
    #expect(decoded.schemaVersion == 1)
    #expect(decoded.activeWindowIndex == 1)
    #expect(decoded.validActiveWindowIndex == 1)
    // Z-order is the array's order, front first.
    #expect(decoded.windows.map(\.frame.width) == [1400, 1000, 1920])
    // Two windows on one project keep independent scopes and viewer state.
    #expect(decoded.windows[0].projectPath == decoded.windows[1].projectPath)
    #expect(decoded.windows[0].sidebarSelection != decoded.windows[1].sidebarSelection)
    #expect(decoded.windows[0].viewerAssetID != nil)
    #expect(decoded.windows[1].viewerAssetID == nil)
    #expect(decoded.windows[1].isMiniaturized)
    #expect(decoded.windows[2].isFullScreen)
}

@Test func everySidebarRowKindRoundTrips() throws {
    let data = try JSONEncoder().encode(allRows)
    let decoded = try JSONDecoder().decode([SidebarSnapshotRow].self, from: data)
    #expect(decoded == allRows)
    #expect(Set(decoded).count == 11)
}

@Test func workspaceLayoutDataIsPreservedAndNilStaysNil() throws {
    let session = sampleSession()
    let decoded = try JSONDecoder().decode(SessionSnapshot.self, from: JSONEncoder().encode(session))
    #expect(decoded.windows[0].workspaceLayoutData == session.windows[0].workspaceLayoutData)
    #expect(decoded.windows[0].workspaceLayoutData != nil)
    #expect(decoded.windows[1].workspaceLayoutData == nil)
    #expect(decoded.windows[2].workspaceLayoutData == nil)
}

@Test func selectionAndRestrictionAreCappedAtSixtyFour() {
    let many = (0..<65).map { _ in AssetID(FileID()) }
    let exact = Array(many.prefix(64))
    let window = WindowSnapshot(
        projectPath: "/p.mirume",
        frame: WindowFrameRect(x: 0, y: 0, width: 900, height: 600),
        selection: many,
        viewerAssetID: many[0],
        viewerRestriction: many
    )
    #expect(window.selection.isEmpty)
    #expect(window.viewerRestriction == nil)
    #expect(window.viewerAssetID == many[0])

    let atCap = WindowSnapshot(
        projectPath: "/p.mirume",
        frame: WindowFrameRect(x: 0, y: 0, width: 900, height: 600),
        selection: exact,
        viewerRestriction: exact
    )
    #expect(atCap.selection == exact)
    #expect(atCap.viewerRestriction == exact)
}

@Test func windowDecodingFillsDefaultsForMissingFields() throws {
    let id = UUID()
    let json = """
    {"schemaVersion":1,"windows":[{"id":"\(id.uuidString)","projectPath":"/a.mirume",
    "frame":{"x":1,"y":2,"width":900,"height":600}}]}
    """
    let decoded = try JSONDecoder().decode(SessionSnapshot.self, from: Data(json.utf8))
    let window = try #require(decoded.windows.first)
    #expect(window.id == id)
    #expect(window.sidebarVisible)
    #expect(!window.inspectorVisible)
    #expect(!window.isMiniaturized && !window.isFullScreen)
    #expect(window.sidebarSelection == [.allMedia])
    #expect(window.filter == .none)
    #expect(window.sort == .captureDate(ascending: true))
    #expect(window.selection.isEmpty)
    #expect(window.workspaceLayoutData == nil)
    #expect(decoded.activeWindowIndex == nil)
}

@Test func anUndecodableWindowIsDroppedAndTheRestSurvive() throws {
    let good = UUID()
    let json = """
    {"schemaVersion":1,"activeWindowIndex":0,"windows":[
      {"id":"not-a-uuid","projectPath":"/a.mirume","frame":{"x":0,"y":0,"width":900,"height":600}},
      {"id":"\(good.uuidString)","projectPath":"/b.mirume","frame":{"x":0,"y":0,"width":900,"height":600},
       "sidebarSelection":[{"someFutureRow":{}},{"localBin":{}}]}
    ]}
    """
    let decoded = try JSONDecoder().decode(SessionSnapshot.self, from: Data(json.utf8))
    #expect(decoded.windows.map(\.id) == [good])
    // The unknown row went; the known one stayed.
    #expect(decoded.windows[0].sidebarSelection == [.localBin])
    // The active index pointed into the old array; it is not trusted.
    #expect(decoded.activeWindowIndex == nil)
}

@Test func outOfRangeActiveIndexIsNotValid() {
    let session = SessionSnapshot(windows: [], activeWindowIndex: 3)
    #expect(session.validActiveWindowIndex == nil)
}

// MARK: - Store

@Test func storeSavesLoadsAndClears() throws {
    let (store, directory) = tempStore()
    #expect(store.url.lastPathComponent == "session.json")
    #expect(store.url.deletingLastPathComponent().standardizedFileURL == directory.standardizedFileURL)
    #expect(!FileManager.default.fileExists(atPath: directory.path))

    let session = sampleSession()
    try store.save(session)
    #expect(store.load() == session)

    // Overwrites in place, atomically: the second save is what loads.
    let fewer = SessionSnapshot(windows: [session.windows[2]], activeWindowIndex: 0)
    try store.save(fewer)
    #expect(store.load() == fewer)

    // Zero windows is a session too — the user closed them all.
    let empty = SessionSnapshot(windows: [])
    try store.save(empty)
    #expect(store.load() == empty)

    try store.clear()
    #expect(store.load() == nil)
    // Clearing what is not there is not an error.
    try store.clear()
}

@Test func storeLoadsNilWhenTheFileIsMissing() {
    let (store, _) = tempStore()
    #expect(store.load() == nil)
}

@Test func storeLoadsNilForCorruptJSON() throws {
    let (store, directory) = tempStore()
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    try Data("{ not json".utf8).write(to: store.url)
    #expect(store.load() == nil)

    try Data(#"{"schemaVersion":1}"#.utf8).write(to: store.url)
    #expect(store.load() == nil)

    try Data(#"[1,2,3]"#.utf8).write(to: store.url)
    #expect(store.load() == nil)
}

@Test func storeLoadsNilForAnUnknownSchemaVersion() throws {
    let (store, directory) = tempStore()
    try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    var future = sampleSession()
    future.schemaVersion = 2
    try Data(JSONEncoder().encode(future)).write(to: store.url)
    #expect(store.load() == nil)

    let missingVersion = #"{"windows":[]}"#
    try Data(missingVersion.utf8).write(to: store.url)
    #expect(store.load() == nil)
}

// MARK: - Clamping

private let minSize = (width: 880.0, height: 560.0)
private let primary = WindowFrameRect(x: 0, y: 0, width: 1512, height: 944)
/// An external display to the right of the primary one.
private let external = WindowFrameRect(x: 1512, y: -200, width: 2560, height: 1415)

@Test func aFrameFullyOnScreenIsUnchanged() {
    let frame = WindowFrameRect(x: 100, y: 50, width: 1200, height: 800)
    #expect(frame.clamped(onto: [primary, external], minSize: minSize) == frame)
    let onExternal = WindowFrameRect(x: 2000, y: 100, width: 1600, height: 1000)
    #expect(onExternal.clamped(onto: [primary, external], minSize: minSize) == onExternal)
}

@Test func aFramePartlyOffEachEdgeIsShiftedBackOn() {
    let screens = [primary]
    // Off the right.
    let right = WindowFrameRect(x: 1000, y: 50, width: 1000, height: 700)
        .clamped(onto: screens, minSize: minSize)
    #expect(right == WindowFrameRect(x: 512, y: 50, width: 1000, height: 700))
    // Off the left.
    let left = WindowFrameRect(x: -300, y: 50, width: 1000, height: 700)
        .clamped(onto: screens, minSize: minSize)
    #expect(left == WindowFrameRect(x: 0, y: 50, width: 1000, height: 700))
    // Off the top (AppKit's y grows upwards).
    let top = WindowFrameRect(x: 100, y: 500, width: 1000, height: 700)
        .clamped(onto: screens, minSize: minSize)
    #expect(top == WindowFrameRect(x: 100, y: 244, width: 1000, height: 700))
    // Off the bottom.
    let bottom = WindowFrameRect(x: 100, y: -200, width: 1000, height: 700)
        .clamped(onto: screens, minSize: minSize)
    #expect(bottom == WindowFrameRect(x: 100, y: 0, width: 1000, height: 700))
}

@Test func aFrameStraddlingTwoScreensLandsOnTheOneItOverlapsMost() {
    // Mostly on the external display.
    let frame = WindowFrameRect(x: 1300, y: 100, width: 1200, height: 800)
    let clamped = frame.clamped(onto: [primary, external], minSize: minSize)
    #expect(clamped == WindowFrameRect(x: 1512, y: 100, width: 1200, height: 800))
}

@Test func aFrameOnADisconnectedDisplayIsCentredOnThePrimaryScreen() {
    // Saved on the external display, which is gone now.
    let frame = WindowFrameRect(x: 2200, y: 200, width: 1200, height: 800)
    let clamped = frame.clamped(onto: [primary], minSize: minSize)
    #expect(clamped == WindowFrameRect(x: 156, y: 72, width: 1200, height: 800))
}

@Test func anOversizedFrameIsShrunkToTheScreen() {
    // A 2560×1415 window from the big display, onto a laptop.
    let frame = WindowFrameRect(x: 0, y: 0, width: 2560, height: 1415)
    let clamped = frame.clamped(onto: [primary], minSize: minSize)
    #expect(clamped == primary)
}

@Test func theMinimumSizeIsKeptUnlessTheScreenIsSmaller() {
    let tiny = WindowFrameRect(x: 10, y: 10, width: 300, height: 200)
    #expect(tiny.clamped(onto: [primary], minSize: minSize)
        == WindowFrameRect(x: 10, y: 10, width: 880, height: 560))

    let smallScreen = WindowFrameRect(x: 0, y: 0, width: 800, height: 500)
    #expect(tiny.clamped(onto: [smallScreen], minSize: minSize)
        == WindowFrameRect(x: 0, y: 0, width: 800, height: 500))
}

@Test func noScreensLeavesTheFrameButHonoursTheMinimum() {
    let frame = WindowFrameRect(x: 5000, y: -3000, width: 1200, height: 800)
    #expect(frame.clamped(onto: [], minSize: minSize) == frame)
    let small = WindowFrameRect(x: 5, y: 5, width: 100, height: 100)
    #expect(small.clamped(onto: [], minSize: minSize)
        == WindowFrameRect(x: 5, y: 5, width: 880, height: 560))
}
