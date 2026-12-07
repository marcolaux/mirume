import Foundation
import Testing
@testable import MirumeDevelop

/// `ExportDestination` — the one rule that keeps exports, LUTs and style files
/// off cards, out of Immich's media root, out of every project's source
/// folders and out of the app's own data (review 2026-11-09, finding 3).
@Suite("Export destination")
struct ExportDestinationTests {
    /// No file system: paths are taken as spelled.
    static let asSpelled: @Sendable (URL) -> URL = { $0 }

    func forbidden(_ entries: [(String, ExportDestination.Problem)]) -> ExportDestination.Forbidden {
        var forbidden = ExportDestination.Forbidden()
        for (path, reason) in entries { forbidden.insert(path: path, reason, resolve: Self.asSpelled) }
        return forbidden
    }

    func problem(_ path: String, _ forbidden: ExportDestination.Forbidden) -> ExportDestination.Problem? {
        ExportDestination.problem(for: URL(fileURLWithPath: path, isDirectory: true), in: forbidden,
                                  resolve: Self.asSpelled)
    }

    @Test("A folder on a card is refused, wherever on the card it is")
    func cardIsRefused() {
        let rules = forbidden([("/Volumes/EOS_DIGITAL", .onCard)])
        #expect(problem("/Volumes/EOS_DIGITAL", rules) == .onCard)
        #expect(problem("/Volumes/EOS_DIGITAL/DCIM/100CANON", rules) == .onCard)
        #expect(problem("/Volumes/EOS_DIGITAL/DCIM/100CANON/", rules) == .onCard)
    }

    @Test("Containment is by whole components")
    func componentWise() {
        let rules = forbidden([("/Volumes/A", .onCard), ("/Users/me/Photos", .insideSource)])
        #expect(problem("/Volumes/AB", rules) == nil)
        #expect(problem("/Volumes/AB/DCIM", rules) == nil)
        #expect(problem("/Users/me/Photos 2", rules) == nil)
        #expect(problem("/Users/me/PhotosExport", rules) == nil)
        #expect(problem("/Users/me", rules) == nil)
    }

    @Test("Case and Unicode form never turn an inside into an outside")
    func caseAndNormalizationFold() {
        // "Ä" precomposed in the rule, decomposed (as SMB may hand it back) in the destination.
        let rules = forbidden([("/Volumes/NAS/Fotos/\u{00C4}rger", .insideSource)])
        #expect(problem("/volumes/nas/FOTOS/A\u{0308}rger/Export", rules) == .insideSource)
    }

    @Test("Each kind of folder gives its own reason")
    func reasons() {
        let rules = forbidden([
            ("/Volumes/LUMIX", .onCard),
            ("/Volumes/NAS/immich/library", .insideImmichLibrary),
            ("/Volumes/NAS/Projects/Wedding", .insideSource),
            ("/Users/me/Library/Application Support/Mirume", .insideAppData),
        ])
        #expect(problem("/Volumes/LUMIX/DCIM", rules) == .onCard)
        #expect(problem("/Volumes/NAS/immich/library/upload/x", rules) == .insideImmichLibrary)
        #expect(problem("/Volumes/NAS/Projects/Wedding/Day 2", rules) == .insideSource)
        #expect(problem("/Users/me/Library/Application Support/Mirume/LUTs", rules) == .insideAppData)
        #expect(problem("/Volumes/NAS/Exports", rules) == nil)
        #expect(problem("/Users/me/Desktop", rules) == nil)
    }

    @Test("The most specific reason wins, whatever the insertion order")
    func precedence() {
        // A broad source that holds Immich's media root, and a source on a card.
        let rules = forbidden([
            ("/Volumes/NAS", .insideSource),
            ("/Volumes/NAS/immich/library", .insideImmichLibrary),
            ("/Volumes/CARD/DCIM", .insideSource),
            ("/Volumes/CARD", .onCard),
        ])
        #expect(problem("/Volumes/NAS/immich/library/upload", rules) == .insideImmichLibrary)
        #expect(problem("/Volumes/NAS/other", rules) == .insideSource)
        #expect(problem("/Volumes/CARD/DCIM/100", rules) == .onCard)
    }

    @Test("A destination that merely holds a forbidden folder is allowed")
    func parentOfForbiddenIsAllowed() {
        // Exports land in the chosen folder itself, never in a subfolder.
        let rules = forbidden([("/Volumes/NAS/Photos", .insideSource)])
        #expect(problem("/Volumes/NAS", rules) == nil)
    }

    @Test("An empty path names nothing; a root of / holds everything")
    func degenerateFolders() {
        #expect(forbidden([("", .insideImmichLibrary)]).folders.isEmpty)
        let everything = forbidden([("/", .insideSource)])
        #expect(problem("/Users/me/Desktop", everything) == .insideSource)
        #expect(problem("/", everything) == .insideSource)
    }

    @Test("Spelling doesn't matter: dots, doubled slashes, /private")
    func standardizedSpellings() {
        let rules = forbidden([("/Users/me/Photos", .insideSource), ("/private/tmp/card", .onCard)])
        #expect(problem("/Users/me/Exports/../Photos/Day", rules) == .insideSource)
        #expect(problem("/Users/me//Photos/./Day", rules) == .insideSource)
        #expect(problem("/tmp/card/DCIM", rules) == .onCard)
        #expect(problem("/System/Volumes/Data/Users/me/Photos", rules) == .insideSource)
    }

    @Test("A symlink into a forbidden folder is followed, on the real file system")
    func symlinksAreResolved() throws {
        let fm = FileManager.default
        let base = fm.temporaryDirectory.appending(path: "ExportDestinationTests-\(UUID().uuidString)")
        defer { try? fm.removeItem(at: base) }
        let source = base.appending(path: "Source/Day 1", directoryHint: .isDirectory)
        try fm.createDirectory(at: source, withIntermediateDirectories: true)
        let link = base.appending(path: "Shortcut")
        try fm.createSymbolicLink(at: link, withDestinationURL: base.appending(path: "Source"))
        let outside = base.appending(path: "Exports", directoryHint: .isDirectory)
        try fm.createDirectory(at: outside, withIntermediateDirectories: true)

        var rules = ExportDestination.Forbidden()
        rules.insert(base.appending(path: "Source"), .insideSource)
        #expect(ExportDestination.problem(for: link.appending(path: "Day 1"), in: rules) == .insideSource)
        #expect(ExportDestination.problem(for: link, in: rules) == .insideSource)
        #expect(ExportDestination.problem(for: outside, in: rules) == nil)

        // And the other way round: the forbidden folder given through the link.
        var viaLink = ExportDestination.Forbidden()
        viaLink.insert(link, .insideSource)
        #expect(ExportDestination.problem(for: source, in: viaLink) == .insideSource)
    }

    @Test("Two sets combine")
    func union() {
        var rules = forbidden([("/Volumes/A", .onCard)])
        rules.formUnion(forbidden([("/Volumes/B", .insideSource)]))
        #expect(problem("/Volumes/A/x", rules) == .onCard)
        #expect(problem("/Volumes/B/x", rules) == .insideSource)
    }
}
