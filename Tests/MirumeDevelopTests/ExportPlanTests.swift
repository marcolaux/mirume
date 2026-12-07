import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

/// Where every file of an export goes, what is skipped and why, and which
/// folders are recorded so no scan reads the exports back in.
@Suite("Export plan")
struct ExportPlanTests {
    let today = Calendar(identifier: .gregorian).date(from: DateComponents(year: 2026, month: 11, day: 16, hour: 12))!
    let shot = Calendar(identifier: .gregorian).date(from: DateComponents(year: 2026, month: 11, day: 14, hour: 12))

    func item(_ path: String, clip: Bool = false) -> ExportPlan.Item {
        let url = URL(fileURLWithPath: path)
        return .init(id: AssetID(FileID()), url: url, name: url.deletingPathExtension().lastPathComponent,
                     captureDate: shot, isClip: clip)
    }

    var web: ExportPreset { BuiltInExportPreset.web.preset(named: "Web") }
    var full85: ExportPreset { BuiltInExportPreset.full85.preset(named: "Full 85%") }

    /// A file system of folders only: those listed exist, and the library
    /// holds files under those in `libraryHolds`.
    struct FakeDisk: Sendable {
        var folders: Set<String>
        var libraryHolds: Set<String> = []
        var media: Set<String> = []
        var readOnly: Set<String> = []
        var libraryAnswers = true

        var probe: ExportPlan.Probe {
            let disk = self
            return ExportPlan.Probe(
                resolve: { $0 },
                exists: { disk.folders.contains($0.standardizedFileURL.path) },
                isWritable: { !disk.readOnly.contains($0.standardizedFileURL.path) },
                holdsLibraryFiles: { registration in
                    disk.libraryAnswers ? disk.libraryHolds.contains(registration.rootPath + "/" + registration.relativePath) : nil
                },
                holdsMedia: { disk.media.contains($0.standardizedFileURL.path) })
        }
    }

    let sources = ["/Volumes/NAS/Photos"]
    var disk: FakeDisk {
        FakeDisk(folders: ["/", "/Volumes", "/Volumes/NAS", "/Volumes/NAS/Photos", "/Volumes/NAS/Photos/Shoot",
                           "/Volumes/NAS/Photos/Shoot/Day2", "/Users", "/Users/me", "/Users/me/Exports"])
    }

    func plan(_ items: [ExportPlan.Item], _ presets: [ExportPreset], chosen: URL? = nil, disk: FakeDisk? = nil,
              forbidden: ExportDestination.Forbidden = .init(), registered: [String] = []) async -> ExportPlan.Plan {
        let draft = ExportPlan.draft(items: items, presets: presets, chosenFolder: chosen, today: today)
        let facts = await ExportPlan.facts(for: draft, forbidden: forbidden, sources: sources, registered: registered,
                                           probe: (disk ?? self.disk).probe)
        return ExportPlan.finish(draft, facts: facts)
    }

    @Test("Every ticked preset for every item: export/IMG_123-web.jpg beside the original")
    func namesAndFolders() async {
        let items = [item("/Volumes/NAS/Photos/Shoot/IMG_123.ARW"), item("/Volumes/NAS/Photos/Shoot/Day2/IMG_200.JPG")]
        let result = await plan(items, [web, full85])
        #expect(result.skips.isEmpty)
        #expect(result.outputs.map { $0.folder.path + "/" + $0.base + "." + $0.ext } == [
            "/Volumes/NAS/Photos/Shoot/export/IMG_123-web.jpg",
            "/Volumes/NAS/Photos/Shoot/export/IMG_123-full-85.jpg",
            "/Volumes/NAS/Photos/Shoot/Day2/export/IMG_200-web.jpg",
            "/Volumes/NAS/Photos/Shoot/Day2/export/IMG_200-full-85.jpg",
        ])
        #expect(result.registrations == [
            .init(rootPath: "/Volumes/NAS/Photos", relativePath: "Shoot/export"),
            .init(rootPath: "/Volumes/NAS/Photos", relativePath: "Shoot/Day2/export"),
        ])
    }

    @Test("Clips: left out by a photos-only preset, written as .mov by the rest")
    func clips() async {
        var photosOnly = web
        photosOnly.clips = .skip
        let result = await plan([item("/Volumes/NAS/Photos/Shoot/C0001.MP4", clip: true)], [photosOnly, full85])
        #expect(result.outputs.map(\.base) == ["C0001-full-85"])
        #expect(result.outputs.first?.ext == "mov" && result.outputs.first?.isClip == true)
        #expect(result.skips.isEmpty, "left out is not a problem")
    }

    @Test("A fixed folder with a date structure, outside every source: nothing recorded")
    func fixedFolderOutsideSources() async {
        var preset = full85
        preset.location = ExportLocation(base: .folder(path: "/Users/me/Exports"), subfolder: "{date}/{preset}")
        let result = await plan([item("/Volumes/NAS/Photos/Shoot/IMG_1.JPG")], [preset])
        #expect(result.outputs.map(\.folder.path) == ["/Users/me/Exports/2026-11-14/full-85"])
        #expect(result.registrations.isEmpty)
    }

    @Test("The folder chosen in the sheet; none chosen skips that preset only")
    func chosenFolder() async {
        var preset = web
        preset.location = ExportLocation(base: .chosenWhenExporting, subfolder: "{today}")
        let items = [item("/Volumes/NAS/Photos/Shoot/IMG_1.JPG")]
        let none = await plan(items, [preset, full85])
        #expect(none.outputs.map(\.base) == ["IMG_1-full-85"])
        #expect(none.skips.map(\.problem) == [.noFolderChosen])
        let chosen = await plan(items, [preset], chosen: URL(fileURLWithPath: "/Users/me/Exports"))
        #expect(chosen.outputs.map(\.folder.path) == ["/Users/me/Exports/2026-11-16"])
    }

    @Test("Next to the original needs a subfolder; a subfolder never leaves its base")
    func subfolderRules() async {
        var bare = web
        bare.location.subfolder = " "
        var escaping = full85
        escaping.location.subfolder = "../elsewhere"
        let result = await plan([item("/Volumes/NAS/Photos/Shoot/IMG_1.JPG")], [bare, escaping])
        #expect(result.outputs.isEmpty)
        #expect(Set(result.skips.map(\.problem)) == [.noSubfolder, .subfolder(.relativeStep)])
    }

    @Test("Only the folder the export creates is recorded, never one above it that is already there")
    func registersTheCreatedFolder() async {
        // export/ exists already (not ours, empty); the date folder below it is new.
        var preset = web
        preset.location.subfolder = "export/{today}"
        var disk = self.disk
        disk.folders.insert("/Volumes/NAS/Photos/Shoot/export")
        let result = await plan([item("/Volumes/NAS/Photos/Shoot/IMG_1.JPG")], [preset], disk: disk)
        #expect(result.registrations == [.init(rootPath: "/Volumes/NAS/Photos", relativePath: "Shoot/export/2026-11-16")])

        // A fixed folder inside a source that is already there: /Photos/Exports
        // is recorded only because the export goes straight into it, and only
        // when it holds nothing the library reads.
        var fixed = full85
        fixed.location = ExportLocation(base: .folder(path: "/Volumes/NAS/Photos/Exports"), subfolder: "")
        disk.folders.insert("/Volumes/NAS/Photos/Exports")
        let into = await plan([item("/Volumes/NAS/Photos/Shoot/IMG_1.JPG")], [fixed], disk: disk)
        #expect(into.registrations == [.init(rootPath: "/Volumes/NAS/Photos", relativePath: "Exports")])
    }

    @Test("An existing folder the library or the scan reads is never used", arguments: ["library", "media"])
    func refusesFoldersWithPhotos(kind: String) async {
        var disk = self.disk
        disk.folders.insert("/Volumes/NAS/Photos/Shoot/export")
        if kind == "library" {
            disk.libraryHolds.insert("/Volumes/NAS/Photos/Shoot/export")
        } else {
            disk.media.insert("/Volumes/NAS/Photos/Shoot/export")
        }
        let result = await plan([item("/Volumes/NAS/Photos/Shoot/IMG_1.JPG")], [web], disk: disk)
        #expect(result.outputs.isEmpty && result.registrations.isEmpty)
        #expect(result.skips.map(\.problem) == [.holdsLibraryFiles])
    }

    @Test("Writing into a source's own folder, or one holding a source, is refused")
    func refusesSources() async {
        var preset = full85
        preset.location = ExportLocation(base: .folder(path: "/Volumes/NAS/Photos"), subfolder: "")
        let into = await plan([item("/Volumes/NAS/Photos/Shoot/IMG_1.JPG")], [preset])
        #expect(into.skips.map(\.problem) == [.holdsLibraryFiles])
    }

    @Test("Under a recorded export folder: nothing new to record")
    func covered() async {
        var disk = self.disk
        disk.folders.insert("/Volumes/NAS/Photos/Shoot/export")
        let result = await plan([item("/Volumes/NAS/Photos/Shoot/IMG_1.JPG")], [web], disk: disk,
                                registered: ["/Volumes/NAS/Photos/Shoot/export"])
        #expect(result.outputs.count == 1 && result.registrations.isEmpty)
    }

    @Test("Nested sources each record the folder, as each sees it")
    func nestedSources() async {
        let draft = ExportPlan.draft(items: [item("/Volumes/NAS/Photos/Shoot/IMG_1.JPG")], presets: [web],
                                     chosenFolder: nil, today: today)
        let facts = await ExportPlan.facts(for: draft, forbidden: .init(),
                                           sources: ["/Volumes/NAS/Photos", "/Volumes/NAS/Photos/Shoot"],
                                           registered: [], probe: disk.probe)
        let result = ExportPlan.finish(draft, facts: facts)
        #expect(result.registrations == [
            .init(rootPath: "/Volumes/NAS/Photos", relativePath: "Shoot/export"),
            .init(rootPath: "/Volumes/NAS/Photos/Shoot", relativePath: "export"),
        ])
    }

    @Test("Cards, Immich folders, offline originals, read-only folders and an unanswered library are skipped")
    func refusals() async {
        let onCard = item("/Volumes/LUMIX/DCIM/100_PANA/P100.JPG")
        let inImmich = item("/Volumes/NAS/immich/library/admin/2026/IMG_9.JPG")
        let offline = item("/Volumes/Gone/Shoot/IMG_7.JPG")
        var forbidden = ExportDestination.Forbidden()
        forbidden.insert(path: "/Volumes/LUMIX", .onCard, resolve: { $0 })
        forbidden.insert(path: "/Volumes/NAS/immich/library", .insideImmichLibrary, resolve: { $0 })
        var disk = self.disk
        disk.folders.formUnion(["/Volumes/LUMIX/DCIM/100_PANA", "/Volumes/NAS/immich/library/admin/2026"])
        let result = await plan([onCard, inImmich, offline], [web], disk: disk, forbidden: forbidden)
        #expect(result.outputs.isEmpty)
        #expect(result.skips.map(\.problem) == [.destination(.onCard), .destination(.insideImmichLibrary), .missing])

        var locked = self.disk
        locked.readOnly.insert("/Volumes/NAS/Photos/Shoot")
        let readOnly = await plan([item("/Volumes/NAS/Photos/Shoot/IMG_1.JPG")], [web], disk: locked)
        #expect(readOnly.skips.map(\.problem) == [.readOnly])

        var silent = self.disk
        silent.folders.insert("/Volumes/NAS/Photos/Shoot/export")
        silent.libraryAnswers = false
        let unchecked = await plan([item("/Volumes/NAS/Photos/Shoot/IMG_1.JPG")], [web], disk: silent)
        #expect(unchecked.skips.map(\.problem) == [.unchecked], "fails closed")
    }

    @Test("Skips are counted per preset for the summary")
    func skipCounts() async {
        let items = [item("/Volumes/Gone/a.JPG"), item("/Volumes/Gone/b.JPG"), item("/Volumes/NAS/Photos/Shoot/c.JPG")]
        let result = await plan(items, [web])
        #expect(result.skipCounts(by: web.id) == [.missing: 2])
        #expect(result.outputs.count == 1)
    }
}
