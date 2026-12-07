import Foundation
import Testing
import MirumeDevelop

@Suite("A remembered project that cannot be opened")
struct ProjectLocateTests {
    @Test("A path under /Volumes depends on that volume's mount point")
    func mountPoint() {
        #expect(ProjectLocate.volumeMountPoint(of: URL(filePath: "/Volumes/NAS/Projects/Trip 2026.mirume"))
            == URL(filePath: "/Volumes/NAS", directoryHint: .isDirectory))
        #expect(ProjectLocate.volumeMountPoint(of: URL(filePath: "/Users/x/Projects/Japan.mirume")) == nil)
        #expect(ProjectLocate.volumeMountPoint(of: URL(filePath: "/Volumes/NAS")) == nil)
    }

    @Test("Missing file on a mounted volume is not found; on an unmounted one, the volume is named")
    func absence() {
        let onNAS = URL(filePath: "/Volumes/NAS/Projects/Trip 2026.mirume")
        #expect(ProjectLocate.absence(of: onNAS, mountPointExists: false) == .volumeUnmounted(volumeName: "NAS"))
        #expect(ProjectLocate.absence(of: onNAS, mountPointExists: true) == .notFound)
        let local = URL(filePath: "/Users/x/Japan.mirume")
        #expect(ProjectLocate.absence(of: local, mountPointExists: false) == .notFound)
    }

    @Test("Only the same id is a match; no id is unverifiable, never a match")
    func match() {
        let id = UUID()
        #expect(ProjectLocate.match(found: id, expected: id) == .same)
        #expect(ProjectLocate.match(found: UUID(), expected: id) == .different)
        #expect(ProjectLocate.match(found: nil, expected: id) == .unverifiable)
    }

    @Test("Unique names stay bare; shared names get their folder, then their folder's path")
    func menuTitles() {
        let titles = ProjectMenuTitles.titles(for: [
            (name: "Trip", path: "/Users/x/Projects/Trip.mirume"),
            (name: "Client", path: "/Users/x/Projects/Client.mirume"),
            (name: "Trip", path: "/Volumes/NAS/Archive/Trip.mirume"),
            (name: "Shoot", path: "/Users/x/A/Work/Shoot.mirume"),
            (name: "Shoot", path: "/Users/x/B/Work/Shoot.mirume"),
        ])
        #expect(titles == [
            "Trip — Projects",
            "Client",
            "Trip — Archive",
            "Shoot — /Users/x/A/Work",
            "Shoot — /Users/x/B/Work",
        ])
    }
}

@Suite("The sidebar's project switcher")
struct ProjectSwitcherMenuTests {
    private static func history(_ count: Int) -> [(id: UUID, name: String, path: String)] {
        (0..<count).map { (id: UUID(), name: "P\($0)", path: "/Projects/P\($0).mirume") }
    }

    @Test("Untitled leads when it is not open; the open project is checked")
    func untitledFirstAndCheck() {
        let history = Self.history(3)
        let rows = ProjectSwitcherMenu.rows(
            history: history, openID: history[1].id, openPath: history[1].path, openIsUntitled: false)
        #expect(rows == [
            .init(kind: .untitled, isChecked: false),
            .init(kind: .project(index: 0, title: "P0"), isChecked: false),
            .init(kind: .project(index: 1, title: "P1"), isChecked: true),
            .init(kind: .project(index: 2, title: "P2"), isChecked: false),
        ])
    }

    @Test("With the untitled session open, it is not listed and nothing is checked")
    func untitledOpen() {
        let rows = ProjectSwitcherMenu.rows(
            history: Self.history(2), openID: UUID(), openPath: "/x", openIsUntitled: true)
        #expect(rows.map(\.kind) == [.project(index: 0, title: "P0"), .project(index: 1, title: "P1")])
        #expect(rows.allSatisfy { !$0.isChecked })
    }

    @Test("At most fifteen projects")
    func cap() {
        let rows = ProjectSwitcherMenu.rows(
            history: Self.history(20), openID: nil, openPath: nil, openIsUntitled: true)
        #expect(rows.count == ProjectSwitcherMenu.historyLimit)
    }

    @Test("A document without an id is recognised by its path, and only then")
    func idlessByPath() {
        let history = Self.history(2)
        let byPath = ProjectSwitcherMenu.rows(
            history: history, openID: nil, openPath: history[0].path, openIsUntitled: false)
        #expect(byPath.map(\.isChecked) == [false, true, false])
        // An id that disagrees wins over a path that agrees: another
        // project now at that path is not the remembered one.
        let otherAtPath = ProjectSwitcherMenu.rows(
            history: history, openID: UUID(), openPath: history[0].path, openIsUntitled: false)
        #expect(otherAtPath.map(\.isChecked) == [false, false, false])
    }

    @Test("Colliding names show their folder")
    func collisions() {
        let rows = ProjectSwitcherMenu.rows(
            history: [
                (id: UUID(), name: "Trip", path: "/A/Trip.mirume"),
                (id: UUID(), name: "Trip", path: "/B/Trip.mirume"),
            ],
            openID: nil, openPath: nil, openIsUntitled: true)
        #expect(rows.map(\.kind) == [.project(index: 0, title: "Trip — A"), .project(index: 1, title: "Trip — B")])
    }
}
