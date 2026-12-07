import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

/// `EditTargets` and `PinnedLUTs.required` — the command-target and export
/// LUT rules (review 2026-11-09, findings 9, 10 and 11).
@Suite("Edit targets")
struct EditTargetsTests {
    @Test("A pair's edit is the RAW's, else the JPEG's, else the RAW")
    func pairSide() {
        func side(_ edited: Set<String>) -> String {
            EditTargets.pairSide(raw: "raw", jpeg: "jpeg") { edited.contains($0) }
        }
        #expect(side([]) == "raw")
        #expect(side(["raw"]) == "raw")
        #expect(side(["jpeg"]) == "jpeg")
        #expect(side(["raw", "jpeg"]) == "raw")
    }

    @Test("Export in the viewer takes the frame only, never selected clips")
    func viewerExportIsTheFrame() {
        let clips: Set<Int> = [7, 8]
        let targets = EditTargets.export(commandTargets: [1], selection: [1, 7, 8],
                                         viewerIsOpen: true) { clips.contains($0) }
        #expect(targets == [1])
    }

    @Test("Export over the grid adds the selection's clips once")
    func gridExportAddsClips() {
        let clips: Set<Int> = [7, 8]
        let targets = EditTargets.export(commandTargets: [1, 2, 7], selection: [1, 2, 7, 8, 9],
                                         viewerIsOpen: false) { clips.contains($0) }
        #expect(targets == [1, 2, 7, 8])
    }

    @Test("Only the LUTs a render draws need a cube, once per digest and domain")
    func requiredLUTs() {
        var recipe = EditRecipe()
        #expect(PinnedLUTs.required(by: recipe).isEmpty)
        recipe.luts = [
            .init(digest: "off", isEnabled: false),
            .init(digest: "zero", intensity: 0),
            .init(digest: ""),
            .init(digest: "b"),
        ]
        #expect(PinnedLUTs.required(by: recipe).map(\.digest) == ["b"])
        recipe.luts = [
            .init(digest: "a"),
            .init(digest: "a", inputDomain: .displaySRGB, intensity: 50),
            .init(digest: "a", inputDomain: .panasonicVLog),
        ]
        let required = PinnedLUTs.required(by: recipe)
        #expect(required.map(\.digest) == ["a", "a"])
        #expect(required.map(\.inputDomain) == [.displaySRGB, .panasonicVLog])
    }

    @Test("Entries past the stack cap are not required")
    func requiredRespectsCap() {
        var recipe = EditRecipe()
        recipe.luts = (0...EditRecipe.LUT.maxStack).map { .init(digest: "d\($0)") }
        let required = PinnedLUTs.required(by: recipe).map(\.digest)
        #expect(required.count == EditRecipe.LUT.maxStack)
        #expect(!required.contains("d\(EditRecipe.LUT.maxStack)"))
    }

    @Test("A pinned resolver answers only what it was given, by domain")
    func pinnedResolves() {
        let srgb = LUTCube(dimension: 2, data: Data(count: 2 * 2 * 2 * 16))
        let vlog = LUTCube(dimension: 2, data: Data(repeating: 1, count: 2 * 2 * 2 * 16))
        let one = PinnedLUTs([.init(digest: "a", domain: .displaySRGB): srgb])
        #expect(one.lutCube(for: "a") == srgb)
        #expect(one.lutCube(for: "a", domain: .displaySRGB) == srgb)
        #expect(one.lutCube(for: "a", domain: .panasonicVLog) == nil)
        #expect(one.lutCube(for: "b") == nil)
        let two = PinnedLUTs([.init(digest: "a", domain: .displaySRGB): srgb,
                              .init(digest: "a", domain: .panasonicVLog): vlog])
        #expect(two.lutCube(for: "a", domain: .panasonicVLog) == vlog)
        #expect(two.lutCube(for: "a") == nil, "two domains: no single answer")
    }
}
