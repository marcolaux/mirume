import Foundation
import MirumeCore
import MirumeDB

/// The filter-menu rules, in one place.
///
/// The toolbar half of the pair used to be a SwiftUI `FilterBar`; since step 2
/// of the shell plan it is `NSMenuToolbarItem`s in the AppKit window's native
/// toolbar, with the filename search as the system's `NSSearchToolbarItem`.
/// What both halves must not fork is here: the choices, their order, the
/// labels, where the dividers sit, and the writes.
///
/// These persist across scope changes by design, which is the whole reason the
/// chip row exists: a filter that survives the click that changed the subject
/// is otherwise a silent reason the grid is short.
enum FilterBarRules {
    /// `.companion` and `.unsupported` are deliberately absent: an empty `kinds`
    /// set means no items rather than all of them, and sidecars have rows in the
    /// library that must never reach the grid.
    static let filterableKinds: [MediaKind] = [.photo, .raw, .video]

    static func label(for kind: MediaKind) -> String {
        switch kind {
        case .photo: return String(localized: "Photos")
        case .raw: return String(localized: "RAW")
        case .video: return String(localized: "Video")
        case .companion, .unsupported: return String(localized: "Other")
        }
    }

    // MARK: - Menu contents

    /// One selectable entry of a filter menu: its title, its value, and
    /// whether a separator belongs above it.
    struct Choice<Value: Hashable> {
        let title: String
        let value: Value
        let dividerBefore: Bool

        init(_ title: String, _ value: Value, dividerBefore: Bool = false) {
            self.title = title
            self.value = value
            self.dividerBefore = dividerBefore
        }
    }

    /// Built rather than stored: the star rows read a live `stars` count into
    /// their keys, and a stored literal would fold the count into the key
    /// instead of leaving it `%lld` for the catalog.
    static var ratingChoices: [Choice<RatingFilter>] {
        var choices: [Choice<RatingFilter>] = [
            Choice(String(localized: "Any Rating"), .any),
            Choice(String(localized: "Unrated"), .unrated, dividerBefore: true),
        ]
        for stars in 1...5 {
            // Concatenating a localised " and up" onto the stars would
            // put the ordering of the two beyond a translator's reach.
            choices.append(Choice(String(localized: "\(stars) stars and up"), .atLeast(stars)))
        }
        choices.append(Choice(String(localized: "Rejected"), .rejected, dividerBefore: true))
        return choices
    }

    static let sortChoices: [Choice<GridSort>] = [
        Choice(String(localized: "Capture Date, Oldest First"), .captureDate(ascending: true)),
        Choice(String(localized: "Capture Date, Newest First"), .captureDate(ascending: false)),
        Choice(String(localized: "Filename"), .filename(ascending: true)),
        Choice(String(localized: "Size"), .size(ascending: false)),
    ]

    /// The Tags menu entry for one tag: name and how many items carry it —
    /// the count the catalog key `%@ (%lld)` wraps.
    static func tagTitle(_ tag: LibraryTag, count: Int) -> String {
        String(localized: "\(tag.name) (\(count))")
    }

    // MARK: - Writes

    static func setRating(_ rating: RatingFilter, in model: WorkspaceTabModel) {
        var filter = model.filter
        filter.rating = rating
        model.setFilter(filter)
    }

    static func setKind(_ kind: MediaKind, isOn: Bool, in model: WorkspaceTabModel) {
        var filter = model.filter
        if isOn { filter.kinds.insert(kind) } else { filter.kinds.remove(kind) }
        model.setFilter(filter)
    }

    /// Any semantics: an item shows when it carries *at least one* of the
    /// selected tags. Unchecking the last one lifts the constraint rather
    /// than emptying the grid — an empty selection here would mean "no tags
    /// at all", which is not what unchecking the last name says.
    static func setTag(_ tag: LibraryTag, isOn: Bool, in model: WorkspaceTabModel) {
        var filter = model.filter
        if isOn {
            var tags = filter.tags ?? []
            tags.insert(tag.id)
            filter.tags = tags
        } else if var tags = filter.tags {
            tags.remove(tag.id)
            filter.tags = tags.isEmpty ? nil : tags
        }
        model.setFilter(filter)
    }

    static func setColorLabel(_ label: ColorLabel, isOn: Bool, in model: WorkspaceTabModel) {
        var filter = model.filter
        if isOn {
            var labels = filter.colorLabels ?? []
            labels.insert(label)
            filter.colorLabels = labels
        } else if var labels = filter.colorLabels {
            labels.remove(label)
            filter.colorLabels = labels.isEmpty ? nil : labels
        }
        model.setFilter(filter)
    }

    static func setSort(_ sort: GridSort, in model: WorkspaceTabModel) {
        model.setSort(sort)
    }
}