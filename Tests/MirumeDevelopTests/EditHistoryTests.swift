import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

@Suite("Edit history")
struct EditHistoryTests {
    let a = AssetID(FileID())
    let b = AssetID(FileID())

    func exposure(_ ev: Double) -> EditRecipe {
        var recipe = EditRecipe()
        recipe.exposure = .init()
        recipe.exposure?.exposure = ev
        return recipe
    }

    func start(_ recipe: EditRecipe?) -> String { recipe == nil ? "Original" : "Start" }

    /// Three steps on `a` from unedited: 0.5, 1, 1.5.
    func threeSteps() -> EditHistoryBook {
        var book = EditHistoryBook()
        var previous: EditRecipe? = nil
        for (index, ev) in [0.5, 1, 1.5].enumerated() {
            book.record(name: "Step \(index + 1)", before: [a: previous], after: [a: exposure(ev)], startName: start)
            previous = exposure(ev)
        }
        return book
    }

    @Test func stepsAreRecordedAfterTheStart() throws {
        let history = try #require(threeSteps()[a])
        #expect(history.entries.map(\.name) == ["Original", "Step 1", "Step 2", "Step 3"])
        #expect(history.cursor == 3)
        #expect(history.entries[0].recipe == nil)
    }

    @Test func undoAndRedoMoveTheCursorByTheRecipe() throws {
        var book = threeSteps()
        book.follow([a: exposure(1)], preferring: .back)
        #expect(book[a]?.cursor == 2)
        book.follow([a: exposure(0.5)], preferring: .back)
        book.follow([a: nil], preferring: .back)
        #expect(book[a]?.cursor == 0, "an unedited picture is the start, however it is spelled")
        book.follow([a: exposure(0.5)], preferring: .forward)
        #expect(book[a]?.cursor == 1)
        #expect(book[a]?.entries.count == 4, "going back keeps the later steps")
    }

    @Test func aNewStepAfterGoingBackDropsWhatLayAhead() throws {
        var book = threeSteps()
        book.move(a, to: 1)
        book.record(name: "Branch", before: [a: exposure(0.5)], after: [a: exposure(-1)], startName: start)
        let history = try #require(book[a])
        #expect(history.entries.map(\.name) == ["Original", "Step 1", "Branch"])
        #expect(history.cursor == 2)
    }

    @Test func undoingAClickInTheListReturnsToWhereItWas() throws {
        var book = threeSteps()
        book.move(a, to: 0)
        // ⌘Z of the click puts back the recipe that was on screen.
        book.follow([a: exposure(1.5)], preferring: .back)
        #expect(book[a]?.cursor == 3)
    }

    @Test func aStepThatChangesNothingIsNotRecorded() {
        var book = EditHistoryBook()
        book.record(name: "Nothing", before: [a: exposure(1)], after: [a: exposure(1)], startName: start)
        #expect(book[a] == nil)
    }

    @Test func aChangeTheHistoryNeverSawIsPickedUp() throws {
        var book = threeSteps()
        // Another window set 3 without this one hearing; then a step here.
        book.record(name: "Here", before: [a: exposure(3)], after: [a: exposure(4)], startName: start)
        let history = try #require(book[a])
        #expect(history.entries.map(\.name) == ["Original", "Step 1", "Step 2", "Step 3", "Start", "Here"])
        #expect(history.current.recipe == exposure(4))
    }

    @Test func oneStepOnManyVersionsGivesEachItsEntry() throws {
        var book = EditHistoryBook()
        book.record(name: "Paste", before: [a: nil, b: exposure(1)], after: [a: exposure(2), b: exposure(2)],
                    startName: start)
        #expect(book[a]?.entries.map(\.name) == ["Original", "Paste"])
        #expect(book[b]?.entries.map(\.name) == ["Start", "Paste"])
    }

    @Test func theStepLimitDropsTheOldestStepButNeverTheStart() throws {
        var book = EditHistoryBook(stepLimit: 4)
        var previous: EditRecipe? = nil
        for step in 1...6 {
            book.record(name: "\(step)", before: [a: previous], after: [a: exposure(Double(step))], startName: start)
            previous = exposure(Double(step))
        }
        let history = try #require(book[a])
        #expect(history.entries.map(\.name) == ["Original", "4", "5", "6"])
        #expect(history.cursor == 3)
    }

    @Test func onlyTheMostRecentlyEditedVersionsKeepAHistory() {
        var book = EditHistoryBook(versionLimit: 2)
        let c = AssetID(FileID())
        for asset in [a, b, c] {
            book.record(name: "Step", before: [asset: nil], after: [asset: exposure(1)], startName: start)
        }
        #expect(book[a] == nil)
        #expect(book[b] != nil)
        #expect(book[c] != nil)
    }

    @Test func aStepNamedForItsControlKeepsItsSection() throws {
        var book = EditHistoryBook()
        book.record(name: "Contrast +12", detail: "Exposure", before: [a: nil], after: [a: exposure(1)],
                    startName: start)
        let step = try #require(book[a]?.current)
        #expect(step.name == "Contrast +12")
        #expect(step.detail == "Exposure")
        #expect(book[a]?.entries.first?.detail == nil, "the start is no control's")
    }
}
