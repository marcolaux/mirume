import Foundation
import Testing
@testable import MirumeDevelop

@Suite("Export presets and groups")
struct ExportPresetTests {
    let names: (BuiltInExportPreset) -> String = { $0.defaultName }

    func library() -> ExportPresetLibrary { .seeded(name: names) }

    @Test("The six built-ins, as the user asked for them")
    func builtIns() throws {
        let lib = library()
        #expect(lib.presets.map(\.name) == ["Instagram", "Web", "Full HD", "720", "Full 100%", "Full 85%"])
        #expect(lib.presets.map(\.fileTag) == ["instagram", "web", "fullhd", "720", "full-100", "full-85"])
        let full100 = try #require(lib.preset(BuiltInExportPreset.full100.id))
        #expect(full100.options.format == .jpeg(quality: 1) && full100.options.size == .original)
        let full85 = try #require(lib.preset(BuiltInExportPreset.full85.id))
        #expect(full85.options.format == .jpeg(quality: 0.85) && full85.options.size == .original)
        #expect(lib.preset(BuiltInExportPreset.fullHD.id)?.options.size == .longEdge(1920))
        #expect(lib.preset(BuiltInExportPreset.hd720.id)?.options.size == .longEdge(1280))
        #expect(lib.preset(BuiltInExportPreset.instagram.id)?.options.size == .fit(width: 1080, height: 1350))
        for preset in lib.presets {
            #expect(preset.options.naming == "{name}-{preset}")
            #expect(preset.location == ExportLocation(base: .nextToOriginal, subfolder: "export"))
            #expect(preset.options.dontEnlarge)
        }
        #expect(lib.checked.isEmpty)
        #expect(Set(lib.presets.map(\.id)).count == 6, "stable, distinct ids")
        #expect(BuiltInExportPreset.web.id == BuiltInExportPreset.web.id)
    }

    @Test("A group's checkbox is all, some or none of its members, and a click ticks or unticks them all")
    func groupTicks() throws {
        var lib = library()
        let web = BuiltInExportPreset.web.id, full = BuiltInExportPreset.full100.id, insta = BuiltInExportPreset.instagram.id
        let id = lib.addGroup(named: "Client delivery", members: [full, web, insta])
        let group = try #require(lib.group(id))
        #expect(lib.checkState(of: group) == .none)
        lib.setChecked(web, true)
        #expect(lib.checkState(of: group) == .some)
        lib.toggle(group: id)
        #expect(lib.checkState(of: group) == .all)
        #expect(lib.checked == [web, full, insta])
        lib.toggle(group: id)
        #expect(lib.checkState(of: group) == .none && lib.checked.isEmpty)
        #expect(lib.checkState(of: ExportPresetGroup(name: "Empty")) == .none)
    }

    @Test("A group refers to its presets: an edit shows through, a delete takes the preset out of it")
    func groupsByReference() throws {
        var lib = library()
        let web = BuiltInExportPreset.web.id
        let id = lib.addGroup(named: "Client", members: [web, BuiltInExportPreset.full85.id])
        var edited = try #require(lib.preset(web))
        edited.options.size = .longEdge(1600)
        lib.update(edited)
        let members = try #require(lib.group(id)).members.compactMap { lib.preset($0) }
        #expect(members.first?.options.size == .longEdge(1600))
        #expect(lib.groups(containing: web).map(\.id) == [id])

        lib.setChecked(web, true)
        lib.selection = .preset(web)
        lib.deletePreset(web)
        #expect(lib.preset(web) == nil)
        #expect(try #require(lib.group(id)).members == [BuiltInExportPreset.full85.id])
        #expect(lib.checked.isEmpty)
        #expect(lib.selection == .preset(BuiltInExportPreset.fullHD.id), "the neighbour is selected")
    }

    @Test("Duplicate copies right after, with its own name and file tag, and selects the copy")
    func duplicate() throws {
        var lib = library()
        let web = BuiltInExportPreset.web.id
        let duplicated = lib.duplicatePreset(web, named: "Web copy")
        let copyID = try #require(duplicated)
        let copy = try #require(lib.preset(copyID))
        #expect(lib.presets.map(\.name).prefix(3) == ["Instagram", "Web", "Web copy"])
        #expect(copy.fileTag == "web-copy" && copy.builtIn == nil)
        #expect(copy.options == lib.preset(web)?.options)
        #expect(lib.selection == .preset(copyID))
        let duplicatedAgain = lib.duplicatePreset(web, named: "Web copy")
        let again = try #require(duplicatedAgain)
        #expect(lib.preset(again)?.fileTag == "web-copy-2", "never the same file names as another preset")

        let group = lib.addGroup(named: "Client", members: [web, copyID])
        let duplicatedGroup = lib.duplicateGroup(group, named: "Client copy")
        let groupCopy = try #require(duplicatedGroup)
        #expect(lib.group(groupCopy)?.members == [web, copyID])
        #expect(lib.groups.map(\.name) == ["Client", "Client copy"])
    }

    @Test("Restore resets edited built-ins in place and brings deleted ones back where they belong")
    func restore() throws {
        var lib = library()
        var web = try #require(lib.preset(BuiltInExportPreset.web.id))
        web.options.size = .longEdge(800)
        web.name = "My web"
        lib.update(web)
        lib.deletePreset(BuiltInExportPreset.fullHD.id)
        lib.deletePreset(BuiltInExportPreset.instagram.id)
        let mine = lib.addPreset(named: "Print")
        let group = lib.addGroup(named: "Client", members: [BuiltInExportPreset.web.id])
        lib.setChecked(BuiltInExportPreset.web.id, true)

        lib.restoreBuiltIns(name: names)
        #expect(lib.presets.map(\.name) == ["Instagram", "Web", "Full HD", "720", "Full 100%", "Full 85%", "Print"])
        #expect(lib.preset(BuiltInExportPreset.web.id)?.options.size == .longEdge(2048))
        #expect(lib.preset(mine) != nil)
        #expect(lib.group(group)?.members == [BuiltInExportPreset.web.id], "groups keep pointing at it")
        #expect(lib.checked.contains(BuiltInExportPreset.web.id), "ticks survive")
    }

    @Test("The library survives a round trip, and an unreadable preset costs only itself")
    func lenientDecoding() throws {
        var lib = library()
        lib.addGroup(named: "Client", members: [BuiltInExportPreset.web.id])
        lib.setChecked(BuiltInExportPreset.web.id, true)
        lib.lastFolder = "/Volumes/NAS/Exports"
        let data = try JSONEncoder().encode(lib)
        #expect(try JSONDecoder().decode(ExportPresetLibrary.self, from: data) == lib)

        // One preset broken, one group pointing at a preset that is gone.
        var json = try #require(try JSONSerialization.jsonObject(with: data) as? [String: Any])
        var presets = try #require(json["presets"] as? [[String: Any]])
        presets[1]["id"] = 42
        json["presets"] = presets
        let broken = try JSONSerialization.data(withJSONObject: json)
        let back = try JSONDecoder().decode(ExportPresetLibrary.self, from: broken)
        #expect(back.presets.count == 5)
        #expect(back.group(lib.groups[0].id)?.members == [], "a member that didn't load is dropped")
        #expect(back.checked.isEmpty)
        #expect(back.lastFolder == "/Volumes/NAS/Exports")
    }

    @Test("A preset saved without the newer fields still loads, with defaults for them")
    func oldPresetFields() throws {
        let json = #"{"id":"5B3C6E0A-1C2B-4E7E-9E55-0E0C2F4C7A11","name":"Print 30×40","options":{"format":{"tiff16":{}}}}"#
        let preset = try JSONDecoder().decode(ExportPreset.self, from: Data(json.utf8))
        #expect(preset.fileTag == "print-30-40")
        #expect(preset.options.format == .tiff16 && preset.options.dontEnlarge == false)
        #expect(preset.clips == .hevc && preset.location == ExportLocation())
    }
}

@Suite("Export settings store")
struct ExportSettingsStoreTests {
    let names = ExportSettingsStore.Names(builtIn: { $0.defaultName }, previousSettings: "Previous Settings")

    func legacyPresets() throws -> Data {
        let options = ExportOptions(format: .jpeg(quality: 0.8), size: .longEdge(2048), colorSpace: .displayP3,
                                    metadata: .noGPS, naming: "{name}_web")
        let json: [[String: Any]] = [[
            "id": "0B7F3A5E-8C1D-4E2A-9F6B-1A2B3C4D5E6F", "name": "Web",
            "options": try JSONSerialization.jsonObject(with: JSONEncoder().encode(options)),
            "videoFormat": "prores422",
        ]]
        return try JSONSerialization.data(withJSONObject: json)
    }

    @Test("First run: the built-ins, nothing ticked, no folder")
    func firstRun() {
        let lib = ExportSettingsStore.migrated(legacyPresets: nil, legacyOptions: nil, legacyVideoFormat: nil,
                                               legacyFolder: nil, names: names)
        #expect(lib.presets.count == 6 && lib.checked.isEmpty && lib.lastFolder == nil)
    }

    @Test("The old sheet's presets, last settings and folder carry over")
    func migration() throws {
        var old = ExportOptions(format: .heif10(quality: 0.7), size: .percent(50))
        old.naming = "{date}_{counter}"
        let lib = ExportSettingsStore.migrated(
            legacyPresets: try legacyPresets(), legacyOptions: try JSONEncoder().encode(old),
            legacyVideoFormat: "prores422", legacyFolder: "/Users/me/Exports", names: names)
        #expect(lib.presets.count == 8)
        // The old "Web" keeps its id and naming, saves where the user chooses,
        // and gets a tag that doesn't clash with the built-in Web's.
        let web = try #require(lib.presets.first { $0.name == "Web" && $0.builtIn == nil })
        #expect(web.id.uuidString == "0B7F3A5E-8C1D-4E2A-9F6B-1A2B3C4D5E6F")
        #expect(web.options.naming == "{name}_web" && web.clips == .prores422)
        #expect(web.location == ExportLocation(base: .chosenWhenExporting) && web.fileTag == "web-2")
        let previous = try #require(lib.presets.last)
        #expect(previous.name == "Previous Settings" && previous.options.format == .heif10(quality: 0.7))
        #expect(previous.options.naming == "{date}_{counter}")
        #expect(lib.checked == [previous.id] && lib.selection == .preset(previous.id))
        #expect(lib.lastFolder == "/Users/me/Exports")
    }

    @Test("Saved and loaded through the defaults; a blob of another version is not trusted")
    func roundTrip() throws {
        let suite = "mirume.tests.export.\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        var lib = ExportSettingsStore.load(from: defaults, names: names)
        lib.setChecked(BuiltInExportPreset.full85.id, true)
        ExportSettingsStore.save(lib, to: defaults)
        #expect(ExportSettingsStore.load(from: defaults, names: names) == lib)
        defaults.set(Data(#"{"version":9,"library":{}}"#.utf8), forKey: ExportSettingsStore.key)
        #expect(ExportSettingsStore.load(from: defaults, names: names).checked.isEmpty, "falls back to a fresh library")
    }
}
