import Foundation
import MirumeCore

/// One version's edit history for this session: Lightroom's History panel.
///
/// The first entry is the recipe the version had when the session first
/// changed it; each later one is a finished step (a slider drag, a button, a
/// paste) and the recipe it left. `cursor` is the entry on screen. Going back
/// keeps the later entries until something new is done there, which drops
/// them, as a new action drops the redo stack.
///
/// It is fed by the window's undo plumbing, not alongside it: a step is
/// recorded where the undo entry is made, and ⌘Z / ⇧⌘Z move the cursor by
/// the recipe they put back (`follow`), so the list and the menu never
/// disagree about where the picture is.
public struct EditHistory: Sendable, Equatable {
    public struct Entry: Sendable, Equatable, Identifiable {
        public let id: UUID
        /// What was done: the control and its value ("Contrast +12"), or
        /// the action ("Paste Settings").
        public let name: String
        /// Where: the tool section a control belongs to, when the name
        /// alone does not say ("Exposure").
        public let detail: String?
        /// Nil for the unedited picture.
        public let recipe: EditRecipe?
        public let date: Date

        public init(id: UUID = UUID(), name: String, detail: String? = nil, recipe: EditRecipe?, date: Date) {
            self.id = id
            self.name = name
            self.detail = detail
            self.recipe = recipe
            self.date = date
        }
    }

    /// Oldest first.
    public private(set) var entries: [Entry]
    public private(set) var cursor: Int
    /// The most entries kept; past it the oldest step goes, never the start.
    public let limit: Int

    public init(start: Entry, limit: Int = 100) {
        entries = [start]
        cursor = 0
        self.limit = max(limit, 2)
    }

    public var current: Entry { entries[cursor] }

    /// A finished step: what lay after the cursor goes, the step is appended
    /// and becomes current.
    public mutating func record(_ entry: Entry) {
        entries.removeSubrange((cursor + 1)...)
        entries.append(entry)
        if entries.count > limit { entries.remove(at: 1) }
        cursor = entries.count - 1
    }

    /// Puts the cursor on an entry: a click in the list. Entries stay.
    public mutating func move(to index: Int) {
        guard entries.indices.contains(index) else { return }
        cursor = index
    }

    public enum Direction: Sendable { case back, forward }

    /// The cursor follows a recipe something else put on screen (undo, redo,
    /// undoing a click in the list): to the nearest entry showing the same
    /// picture, looking `preferring` first. False when no entry does, and
    /// the cursor stays.
    @discardableResult
    public mutating func follow(_ recipe: EditRecipe?, preferring direction: Direction) -> Bool {
        let wanted = Self.key(recipe)
        let back = stride(from: cursor - 1, through: 0, by: -1)
        let forward = stride(from: cursor + 1, to: entries.count, by: 1)
        let order: [Int] = direction == .back ? Array(back) + Array(forward) : Array(forward) + Array(back)
        guard Self.key(entries[cursor].recipe) != wanted else { return true }
        guard let index = order.first(where: { Self.key(entries[$0].recipe) == wanted }) else { return false }
        cursor = index
        return true
    }

    /// What "the same picture" compares: an unedited version is an identity
    /// recipe, whichever way it is spelled.
    public static func key(_ recipe: EditRecipe?) -> EditRecipe { (recipe ?? EditRecipe()).normalized }
}

/// Every version's history this session, for the versions edited most
/// recently: memory stays bounded however long the session runs.
public struct EditHistoryBook: Sendable {
    public private(set) var histories: [AssetID: EditHistory] = [:]
    /// Least recently changed first.
    private var order: [AssetID] = []
    public let versionLimit: Int
    public let stepLimit: Int

    public init(versionLimit: Int = 30, stepLimit: Int = 100) {
        self.versionLimit = max(versionLimit, 1)
        self.stepLimit = stepLimit
    }

    public subscript(asset: AssetID) -> EditHistory? { histories[asset] }

    /// A finished step on these versions: `before` starts a version's
    /// history the first time it changes, `after` is the step's entry.
    /// A version whose picture did not change records nothing.
    public mutating func record(name: String, detail: String? = nil,
                                before: [AssetID: EditRecipe?], after: [AssetID: EditRecipe?],
                                startName: (EditRecipe?) -> String, date: Date = Date()) {
        for (asset, recipe) in after {
            let previous = before[asset] ?? nil
            guard EditHistory.key(previous) != EditHistory.key(recipe) else { continue }
            var history = histories[asset]
                ?? EditHistory(start: .init(name: startName(previous), recipe: previous, date: date), limit: stepLimit)
            // A history that lost track (a change it never saw, from another
            // window, say) is picked up from where the picture really was.
            if EditHistory.key(history.current.recipe) != EditHistory.key(previous),
               !history.follow(previous, preferring: .back) {
                history.record(.init(name: startName(previous), recipe: previous, date: date))
            }
            history.record(.init(name: name, detail: detail, recipe: recipe, date: date))
            store(history, for: asset)
        }
    }

    /// Undo or redo put these recipes back: each version's cursor follows.
    public mutating func follow(_ recipes: [AssetID: EditRecipe?], preferring direction: EditHistory.Direction) {
        for (asset, recipe) in recipes {
            guard var history = histories[asset] else { continue }
            if history.follow(recipe, preferring: direction) { histories[asset] = history }
        }
    }

    /// A click in the list.
    public mutating func move(_ asset: AssetID, to index: Int) {
        guard var history = histories[asset] else { return }
        history.move(to: index)
        store(history, for: asset)
    }

    public mutating func removeAll() {
        histories.removeAll()
        order.removeAll()
    }

    private mutating func store(_ history: EditHistory, for asset: AssetID) {
        histories[asset] = history
        order.removeAll { $0 == asset }
        order.append(asset)
        while order.count > versionLimit {
            histories[order.removeFirst()] = nil
        }
    }
}
