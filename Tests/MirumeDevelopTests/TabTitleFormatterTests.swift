import Foundation
import Testing
import MirumeCore
import MirumeDevelop

private func grid(
    _ scopes: [TabScopeDescriptor], filter: TabFilterSummary = TabFilterSummary(), id: TabID = TabID()
) -> TabTitleInput {
    TabTitleInput(id: id, scopes: scopes, filter: filter)
}

private func folder(_ path: String, root: String? = "Photos") -> TabScopeDescriptor {
    .folder(relativePath: path, rootName: root)
}

private func titles(_ tabs: [TabTitleInput]) -> [String?] {
    let formatted = TabTitleFormatter.format(tabs: tabs)
    return tabs.map { formatted[$0.id]?.title }
}

@Suite("Tab titles in the grid")
struct TabTitleGridTests {
    @Test("Each scope has a name and an icon", arguments: [
        (TabScopeDescriptor.allMedia, "All Media", "square.grid.2x2"),
        (.root(name: "NAS"), "NAS", "folder"),
        (.folder(relativePath: "2025/Ceremony", rootName: "Photos"), "Ceremony", "folder"),
        (.album(name: "Selects"), "Selects", "rectangle.stack"),
        (.immichAlbum(name: "Japan"), "Japan", "rectangle.stack"),
        (.camera("Sony A7 IV"), "Sony A7 IV", "camera"),
        (.unknownCamera, "Unknown Camera", "camera.badge.ellipsis"),
        (.missing, "Missing Files", "exclamationmark.triangle.fill"),
        (.card(name: "EOS_DIGITAL"), "EOS_DIGITAL", "sdcard"),
        (.localBin, "Bin", "trash"),
        (.immichBin, "Immich Bin", "trash"),
    ])
    func scopes(scope: TabScopeDescriptor, title: String, icon: String) {
        let result = TabTitleFormatter.format(grid([scope]))
        #expect(result.title == title)
        #expect(result.systemImage == icon)
        #expect(result.filterBadge == nil)
        #expect(!result.hasActiveFilter)
        #expect(!result.isEdited)
    }

    @Test("No scope means All Media")
    func empty() {
        let result = TabTitleFormatter.format(grid([]))
        #expect(result.title == "All Media")
        #expect(result.systemImage == "square.grid.2x2")
        #expect(result.tooltip == "All Media")
    }

    @Test("Several scopes: the first names the tab and the rest are counted")
    func multiple() {
        let two = TabTitleFormatter.format(grid([folder("2025/Ceremony"), .camera("GR IV")]))
        #expect(two.title == "Ceremony + 1")
        #expect(two.systemImage == "folder")
        #expect(two.tooltip == "2025/Ceremony, GR IV")

        let three = TabTitleFormatter.format(grid([.album(name: "A"), .localBin, .missing]))
        #expect(three.title == "A + 2")
        #expect(three.systemImage == "rectangle.stack")
        #expect(three.tooltip == "A, Bin, Missing Files")
    }

    @Test("Localized labels replace the English words")
    func localized() {
        let labels = TabTitleFormatter.Labels(
            allMedia: "Alle Medien", unknownCamera: "Unbekannte Kamera", missingFiles: "Fehlende Dateien",
            localBin: "Papierkorb", immichBin: "Immich-Papierkorb", unrated: "Unbewertet", rejected: "Abgelehnt")
        let cases: [(TabScopeDescriptor, String)] = [
            (.allMedia, "Alle Medien"), (.unknownCamera, "Unbekannte Kamera"), (.missing, "Fehlende Dateien"),
            (.localBin, "Papierkorb"), (.immichBin, "Immich-Papierkorb"),
        ]
        for (scope, expected) in cases {
            #expect(TabTitleFormatter.format(grid([scope]), labels: labels).title == expected)
        }
        let unrated = grid([], filter: TabFilterSummary(isUnrated: true))
        #expect(TabTitleFormatter.format(unrated, labels: labels).filterBadge == "Unbewertet")
        let rejected = grid([], filter: TabFilterSummary(isRejected: true))
        #expect(TabTitleFormatter.format(tabs: [rejected], labels: labels)[rejected.id]?.filterBadge == "Abgelehnt")
    }

    @Test("Rating filters have a badge that is not part of the title")
    func ratingBadges() {
        let cases: [(TabFilterSummary, String)] = [
            (TabFilterSummary(ratingStars: 4), "★4+"),
            (TabFilterSummary(ratingStars: 1, hasOtherFilters: true), "★1+"),
            (TabFilterSummary(isUnrated: true), "Unrated"),
            (TabFilterSummary(isRejected: true), "Rejected"),
        ]
        for (filter, badge) in cases {
            let result = TabTitleFormatter.format(grid([.allMedia], filter: filter))
            #expect(result.title == "All Media")
            #expect(result.filterBadge == badge)
            #expect(result.hasActiveFilter)
            #expect(filter.compactBadge() == badge)
        }
    }

    @Test("Other filters mark the tab without a badge; an empty filter does neither")
    func otherFilters() {
        let other = TabFilterSummary(hasOtherFilters: true)
        #expect(other.hasActiveFilter)
        #expect(other.compactBadge() == nil)
        for filter in [TabFilterSummary(), TabFilterSummary(ratingStars: 0)] {
            #expect(!filter.hasActiveFilter)
            #expect(filter.compactBadge() == nil)
        }
    }
}

@Suite("Tab title folder disambiguation")
struct TabTitleFolderTests {
    @Test("A unique folder name stands alone")
    func unique() {
        #expect(titles([grid([folder("Shoot A/Day 1")]), grid([folder("Shoot B/Day 2")])]) == ["Day 1", "Day 2"])
    }

    @Test("Shared names carry their parent, and only they do")
    func shared() {
        let tabs = [
            grid([folder("Shoot A/Day 1")]),
            grid([folder("2025/Shoot B/Day 1")]),
            grid([folder("Shoot A/Day 2")]),
        ]
        #expect(titles(tabs) == ["Shoot A/Day 1", "Shoot B/Day 1", "Day 2"])
        #expect(TabTitleFormatter.format(tabs: tabs)[tabs[1].id]?.tooltip == "2025/Shoot B/Day 1")
    }

    @Test("A top-level folder takes its root's name as parent")
    func topLevel() {
        #expect(titles([grid([folder("Day 1", root: "NAS")]), grid([folder("Day 1", root: "Laptop")])])
            == ["NAS/Day 1", "Laptop/Day 1"])
        #expect(titles([grid([folder("Day 1", root: nil)]), grid([folder("Shoot/Day 1")])])
            == ["Day 1", "Shoot/Day 1"])
    }

    @Test("The same folder in two tabs is not ambiguous")
    func sameFolder() {
        let tabs = [
            grid([folder("Shoot A/Day 1")]),
            grid([folder("Shoot A/Day 1")], filter: TabFilterSummary(ratingStars: 3)),
        ]
        #expect(titles(tabs) == ["Day 1", "Day 1"])
    }

    @Test("Viewer tabs and secondary scopes do not make a name ambiguous")
    func onlyGridPrimaries() {
        var viewing = grid([folder("Shoot B/Day 1")])
        viewing.viewer = TabViewerDescriptor(filename: "IMG_1.ARW", mediaKind: .raw)
        let secondary = grid([.allMedia, folder("Shoot C/Day 1")])
        #expect(titles([grid([folder("Shoot A/Day 1")]), viewing, secondary])
            == ["Day 1", "IMG_1.ARW", "All Media + 1"])
    }

    @Test("Disambiguation combines with the scope count")
    func withCount() {
        let tabs = [grid([folder("A/Day 1"), .camera("X")]), grid([folder("B/Day 1")])]
        #expect(titles(tabs) == ["A/Day 1 + 1", "B/Day 1"])
    }

    @Test("The single-tab convenience agrees with the batch, with or without itself among siblings")
    func convenience() {
        let first = grid([folder("A/Day 1")])
        let second = grid([folder("B/Day 1")])
        #expect(TabTitleFormatter.format(first).title == "Day 1")
        #expect(TabTitleFormatter.format(first, siblingTabs: [second]).title == "A/Day 1")
        #expect(TabTitleFormatter.format(first, siblingTabs: [first, second]).title == "A/Day 1")
        // A stale copy of the tab among its siblings does not count against it.
        let stale = grid([folder("C/Day 1")], id: first.id)
        #expect(TabTitleFormatter.format(first, siblingTabs: [stale]).title == "Day 1")
    }

    @Test("An empty relative path is the root itself")
    func rootItself() {
        let result = TabTitleFormatter.format(grid([folder("", root: "NAS")]))
        #expect(result.title == "NAS")
        #expect(result.tooltip == "NAS")
    }
}

@Suite("Tab titles in the viewer")
struct TabTitleViewerTests {
    @Test("Filename, with the icon of its kind", arguments: [
        (MediaKind.raw, "camera.aperture"),
        (.video, "film"),
        (.photo, "photo"),
        (.unsupported, "photo"),
        (.companion, "photo"),
    ])
    func kinds(kind: MediaKind, icon: String) {
        let input = TabTitleInput(
            id: TabID(),
            scopes: [folder("A/Day 1"), .camera("X")],
            filter: TabFilterSummary(ratingStars: 4, hasOtherFilters: true),
            viewer: TabViewerDescriptor(filename: "IMG_0421.ARW", mediaKind: kind))
        let result = TabTitleFormatter.format(input)
        #expect(result == TabTitlePresentation(
            title: "IMG_0421.ARW", systemImage: icon, tooltip: "IMG_0421.ARW"))
    }

    @Test("An edited asset is marked")
    func edited() {
        let input = TabTitleInput(
            id: TabID(), viewer: TabViewerDescriptor(filename: "a.jpg", mediaKind: .photo, isEdited: true))
        #expect(TabTitleFormatter.format(input).isEdited)
    }

    @Test("Every tab gets a presentation, and a repeated id does not trap")
    func batch() {
        let id = TabID()
        let result = TabTitleFormatter.format(tabs: [grid([.allMedia], id: id), grid([.missing], id: id)])
        #expect(result.count == 1)
        #expect(result[id]?.title == "Missing Files")
        #expect(TabTitleFormatter.format(tabs: []).isEmpty)
    }
}
