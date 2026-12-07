import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

@Suite("Log interpretation")
struct LogInterpretationTests {
    func recipe(_ choice: EditRecipe.BaseCharacteristics.LogInterpretation) -> EditRecipe {
        var r = EditRecipe()
        r.base = .init()
        r.base?.logInterpretation = choice
        return r
    }

    @Test("Automatic follows the viewer; an explicit choice overrides it")
    func choice() {
        let box = VideoRecipeBox()
        box.setViewerCorrects(false)
        #expect(!box.correctsLog)
        box.setViewerCorrects(true)
        #expect(box.correctsLog)
        box.set(recipe(.asRecorded))
        #expect(!box.correctsLog)
        box.set(recipe(.corrected))
        box.setViewerCorrects(false)
        #expect(box.correctsLog)
    }

    @Test("The choice survives the video subset and the stored form; automatic is no edit")
    func storage() throws {
        #expect(recipe(.asRecorded).videoSubset.base?.logInterpretation == .asRecorded)
        #expect(recipe(.automatic).normalized.isIdentity)
        let decoded = try EditRecipe.decode(recipe(.corrected).encoded())
        #expect(decoded.base?.logInterpretation == .corrected)
    }
}
