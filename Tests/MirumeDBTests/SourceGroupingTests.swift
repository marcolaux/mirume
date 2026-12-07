import Foundation
import MirumeCore
import Testing
@testable import MirumeDB

@Suite struct SourceGroupingTests {
    private func input(_ path: String, name: String? = nil) -> SourceGrouping.Input {
        let url = URL(fileURLWithPath: path)
        return .init(id: RootID(), url: url, displayName: name ?? url.standardizedFileURL.lastPathComponent)
    }

    /// A compact picture of the arrangement: `Photos[2024/Trip, 2025]`.
    private func shape(_ entries: [SourceGrouping.Entry]) -> [String] {
        entries.map { entry in
            switch entry {
            case .source(_, let label): label
            case .group(let group): "\(group.name)[\(shape(group.entries).joined(separator: ", "))]"
            }
        }
    }

    @Test func siblingsGroupUnderTheirParent() {
        let tree = SourceGrouping.arrange([
            input("/Volumes/NAS/Photos/2024/Trip"), input("/Volumes/NAS/Photos/2025"), input("/Volumes/Card/DCIM"),
        ])
        #expect(shape(tree) == ["Photos[2024/Trip, 2025]", "DCIM"])
        guard case .group(let group) = tree[0] else { Issue.record("no group"); return }
        #expect(group.path == "/Volumes/NAS/Photos")
        #expect(group.memberIDs.count == 2)
    }

    @Test func groupsNest() {
        let tree = SourceGrouping.arrange([
            input("/Volumes/NAS/P/2024/a"), input("/Volumes/NAS/P/2024/b"), input("/Volumes/NAS/P/2025"),
        ])
        #expect(shape(tree) == ["P[2024[a, b], 2025]"])
    }

    @Test func aLoneSourceStaysPlain() {
        #expect(shape(SourceGrouping.arrange([input("/Volumes/NAS/Photos/2024")])) == ["2024"])
    }

    @Test func differentVolumesNeverGroupAtVolumes() {
        let tree = SourceGrouping.arrange([input("/Volumes/NAS/A"), input("/Volumes/Card/B")])
        #expect(shape(tree) == ["A", "B"])
    }

    @Test func aVolumeRootMayBeAGroup() {
        let tree = SourceGrouping.arrange([input("/Volumes/NAS/A"), input("/Volumes/NAS/B"), input("/Volumes/Card/C")])
        #expect(shape(tree) == ["NAS[A, B]", "C"])
    }

    @Test func trailingSlashesAndDotsDoNotMatter() {
        let tree = SourceGrouping.arrange([
            input("/Volumes/NAS/Photos/a/"), input("/Volumes/NAS/Photos/./b"), input("/Volumes/NAS/Photos/c/../d"),
        ])
        #expect(shape(tree) == ["Photos[a, b, d]"])
    }

    @Test func aSourceInsideAnotherIsLeftAlone() {
        let tree = SourceGrouping.arrange([
            input("/Volumes/NAS/Photos"), input("/Volumes/NAS/Photos/2024"), input("/Volumes/NAS/Other"),
        ])
        #expect(shape(tree) == ["Photos", "2024", "Other"])
    }

    @Test func aChosenNameBeatsTheRelativePath() {
        let tree = SourceGrouping.arrange([input("/Volumes/NAS/P/2024/Trip", name: "Japan"), input("/Volumes/NAS/P/2025")])
        #expect(shape(tree) == ["P[Japan, 2025]"])
    }

    @Test func orderFollowsTheInput() {
        let tree = SourceGrouping.arrange([
            input("/Volumes/Card/DCIM"), input("/Volumes/NAS/P/b"), input("/Volumes/NAS/P/a"),
        ])
        #expect(shape(tree) == ["DCIM", "P[b, a]"])
    }
}
