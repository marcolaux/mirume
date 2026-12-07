// AppKit for `IndexPath(item:section:)`, which the collection view speaks in.
import AppKit
import Foundation
import MirumeCore
import MirumeDB

/// A RAW and the JPEG shot alongside it, shown as one item.
///
/// The JPEG is the representative — it carries the identity, the rating and
/// the grid tile — because its embedded preview is what makes the grid fast
/// (a demosaic per cell is the one thing this app must never do). The RAW is
/// what the full view renders, which is the opposite trade and the right one
/// there.
nonisolated struct AssetPair: Sendable {
    var jpeg: Asset
    var raw: Asset
}

/// Everything the grid draws from one fetch: the items in order, the RAW+JPEG
/// pairs folded out of them, the day sections, and the lookups from an id to
/// its place.
///
/// Built off the main actor, whole, and handed over in one assignment. Every
/// part of it is linear in the library, and on the main actor it was the
/// window freezing: at 300,000 files the pairing pass alone was 300 ms, and
/// building the diffable snapshot it replaced — one `appendItems` per item
/// into 2,000 day sections — was measured at 529 *seconds*, because each
/// append into a sectioned snapshot costs time proportional to everything
/// already in it. A scan re-delivers the whole list every half second, so
/// the main thread never came back.
nonisolated struct GridContents: Sendable {
    /// One section per capture day when the grid is sorted by date, one
    /// section for everything otherwise.
    ///
    /// Sections rather than inline header cells: `NSCollectionView` treats a
    /// supplementary view as chrome, so rubber-band selection sweeps straight
    /// across a header instead of stopping at it, ⌘A still means everything,
    /// and shift-click still spans two days. An item pretending to be a header
    /// would break all three.
    enum Section: Hashable, Sendable {
        case all
        case day(Date)
        /// Files Pass B has not reached yet, and files that never had a date.
        /// Last, because "when was this" is the question the grid exists to
        /// answer and the ones that cannot say belong at the end.
        case undated
    }

    struct SectionInfo: Hashable, Sendable {
        var section: Section
        var title: String
        /// Where the section's items sit in `items`. Sections are contiguous
        /// runs, so an index path is a section and an offset into this.
        var range: Range<Int>
    }

    /// Position of a tile within a visible original + virtual-copy family
    /// (only set when 2 or more versions of the same file are visible together).
    enum CopyGroupPosition: Equatable, Sendable {
        case leading(count: Int)
        case middle
        case trailing
    }

    /// In grid order, with the RAW half of every pair taken out and each
    /// file's virtual copies grouped directly behind its original.
    let items: [Asset]
    /// Keyed by the representative's id.
    let pairs: [AssetID: AssetPair]
    /// Read per cell, so stored rather than derived from `pairs`.
    let pairedIDs: Set<AssetID>
    /// Each pair's RAW id to its representative's, so a RAW half — which the
    /// edit and export commands act on for an unedited pair — is found in
    /// one lookup, not a scan of every pair (11 s for 2,000 selected pairs in
    /// a 50,000-pair library, measured 2026-11-16).
    let representativeByRAW: [AssetID: AssetID]
    /// Visual grouping metadata for visible original + virtual-copy runs.
    let copyGroups: [AssetID: CopyGroupPosition]
    let sections: [SectionInfo]
    /// Whether `sections` are days. Carried with the sections rather than read
    /// from the sort, so the two can never disagree while a re-sorted fetch is
    /// still on its way.
    let groupsByDay: Bool
    /// Same ids, same order and same sections as the contents this replaced.
    /// Worked out here so the grid can skip a reload without comparing two
    /// long arrays on the main actor — 80 ms at 300,000 items.
    let isSameLayout: Bool
    private let indexByID: [AssetID: Int]

    static let empty = GridContents(
        items: [], pairs: [:], pairedIDs: [], representativeByRAW: [:], copyGroups: [:], sections: [], groupsByDay: false,
        isSameLayout: false, indexByID: [:]
    )

    // MARK: - Lookups

    func index(of id: AssetID) -> Int? { indexByID[id] }

    func item(_ id: AssetID) -> Asset? {
        indexByID[id].map { items[$0] }
    }

    /// Any item the contents hold, a pair's hidden RAW half included.
    func anyItem(_ id: AssetID) -> Asset? {
        if let item = item(id) { return item }
        return representativeByRAW[id].flatMap { pairs[$0]?.raw }
    }

    /// Where an item sits in the grid; a pair's RAW sits where its
    /// representative does.
    func gridIndex(of id: AssetID) -> Int? {
        indexByID[id] ?? representativeByRAW[id].flatMap { indexByID[$0] }
    }

    func id(at path: IndexPath) -> AssetID? {
        guard sections.indices.contains(path.section) else { return nil }
        let range = sections[path.section].range
        guard path.item >= 0, path.item < range.count else { return nil }
        return items[range.lowerBound + path.item].id
    }

    func item(at path: IndexPath) -> Asset? {
        id(at: path).flatMap(item(_:))
    }

    /// A binary search over the sections, so finding where an id lives costs
    /// the same in a library of a million files as in a card of forty.
    func indexPath(for id: AssetID) -> IndexPath? {
        guard let index = indexByID[id] else { return nil }
        var low = 0
        var high = sections.count - 1
        while low <= high {
            let mid = (low + high) / 2
            let range = sections[mid].range
            if index < range.lowerBound {
                high = mid - 1
            } else if index >= range.upperBound {
                low = mid + 1
            } else {
                return IndexPath(item: index - range.lowerBound, section: mid)
            }
        }
        return nil
    }

    /// These ids in grid order. A selection is a `Set` and has none, and
    /// anything pasted or opened from it has to come out in the order the user
    /// is looking at.
    func assets(in ids: Set<AssetID>) -> [Asset] {
        ids.compactMap { indexByID[$0] }.sorted().map { items[$0] }
    }

    // MARK: - Building

    /// Off the main actor, always: see the type's own comment for what this
    /// cost when it was not.
    @concurrent
    static func build(_ batch: [Asset], groupsByDay: Bool, previous: GridContents) async -> GridContents {
        let (items, pairs, copyGroups) = grouped(batch)
        let sections = groupsByDay ? daySections(items) : [
            SectionInfo(section: .all, title: "", range: 0..<items.count),
        ]
        var indexByID: [AssetID: Int] = [:]
        indexByID.reserveCapacity(items.count)
        for (index, item) in items.enumerated() { indexByID[item.id] = index }

        let isSameLayout = previous.groupsByDay == groupsByDay
            && previous.sections.map(\.range) == sections.map(\.range)
            && previous.items.count == items.count
            && zip(previous.items, items).allSatisfy { $0.id == $1.id }

        var representativeByRAW: [AssetID: AssetID] = [:]
        representativeByRAW.reserveCapacity(pairs.count)
        for (representative, pair) in pairs { representativeByRAW[pair.raw.id] = representative }

        return GridContents(
            items: items,
            pairs: pairs,
            pairedIDs: Set(pairs.keys),
            representativeByRAW: representativeByRAW,
            copyGroups: copyGroups,
            sections: sections,
            groupsByDay: groupsByDay,
            isSameLayout: isSameLayout,
            indexByID: indexByID
        )
    }

    /// Collapses each RAW+JPEG sibling pair to its JPEG and groups virtual
    /// copies directly behind their original (including copies attached to the
    /// RAW half of a RAW+JPEG pair), regardless of sort order.
    ///
    /// `pairKey` comes from the query — root, directory and basename without
    /// the extension — so this is a grouping pass over an already-sorted list
    /// rather than any re-parsing of paths.
    ///
    /// Deliberately strict: exactly one RAW and exactly one photo, and nothing
    /// else sharing the key. `IMG_0001.CR3` beside `IMG_0001.JPG` is a pair;
    /// `IMG_0001.JPG`, `IMG_0001.HEIC` and `IMG_0001.CR3` is an ambiguity, and
    /// silently picking one to hide would lose a file from the grid.
    ///
    /// A filter that admits only one half — "RAW only" — leaves that half
    /// standing alone, which is correct: there is no pair inside the set the
    /// user asked to see.
    static func grouped(
        _ batch: [Asset]
    ) -> (items: [Asset], pairs: [AssetID: AssetPair], copyGroups: [AssetID: CopyGroupPosition]) {
        var byKey: [String: [Asset]] = [:]
        // Originals only. A virtual copy shares its file's pair key, and
        // folding it into the pair would hide it behind the original.
        for item in batch where item.kind.isStill && !item.pairKey.isEmpty && !item.isVirtualCopy {
            byKey[item.pairKey, default: []].append(item)
        }

        var pairs: [AssetID: AssetPair] = [:]
        var absorbed: Set<AssetID> = []
        for (_, group) in byKey where group.count == 2 {
            guard let raw = group.first(where: { $0.kind == .raw }),
                  let jpeg = group.first(where: { $0.kind == .photo })
            else { continue }
            pairs[jpeg.id] = AssetPair(jpeg: jpeg, raw: raw)
            absorbed.insert(raw.id)
        }

        // Filtered rather than rebuilt, so the sort the query established
        // survives untouched.
        let filtered = absorbed.isEmpty ? batch : batch.filter { !absorbed.contains($0.id) }

        // Fast path: when no virtual copies are present, skip copy grouping.
        guard filtered.contains(where: \.isVirtualCopy) else {
            return (filtered, pairs, [:])
        }

        // Map every visible original's FileID (plus each pair's absorbed RAW
        // FileID) to the representative tile ID so virtual copies of a RAW+JPEG
        // pair stay attached directly after the pair's JPEG tile even under
        // size sort or when RAW/JPEG timestamps differ.
        var representativeByFileID: [FileID: AssetID] = [:]
        representativeByFileID.reserveCapacity(filtered.count + pairs.count)
        for item in filtered where !item.isVirtualCopy {
            representativeByFileID[item.fileID] = item.id
        }
        for (representative, pair) in pairs {
            representativeByFileID[pair.raw.fileID] = representative
        }

        var attachedCopies: [AssetID: [Asset]] = [:]
        var attachedIDs: Set<AssetID> = []
        for item in filtered where item.isVirtualCopy {
            if let rep = representativeByFileID[item.fileID] {
                attachedCopies[rep, default: []].append(item)
                attachedIDs.insert(item.id)
            }
        }

        var ordered: [Asset] = []
        ordered.reserveCapacity(filtered.count)
        for item in filtered {
            if attachedIDs.contains(item.id) { continue }
            ordered.append(item)
            if var copies = attachedCopies[item.id] {
                copies.sort {
                    let a = $0.copyNumber ?? 0
                    let b = $1.copyNumber ?? 0
                    if a != b { return a < b }
                    return ($0.id.copyID?.rawValue.uuidString ?? "") < ($1.id.copyID?.rawValue.uuidString ?? "")
                }
                ordered.append(contentsOf: copies)
            }
        }

        // Mark contiguous runs of >= 2 versions sharing the same family so the
        // grid and filmstrip can draw a connected group indicator.
        var copyGroups: [AssetID: CopyGroupPosition] = [:]
        func familyKey(for item: Asset) -> AssetID {
            representativeByFileID[item.fileID] ?? AssetID(item.fileID)
        }
        var runStart = 0
        while runStart < ordered.count {
            let key = familyKey(for: ordered[runStart])
            var runEnd = runStart + 1
            while runEnd < ordered.count && familyKey(for: ordered[runEnd]) == key {
                runEnd += 1
            }
            let count = runEnd - runStart
            if count >= 2 {
                copyGroups[ordered[runStart].id] = .leading(count: count)
                for i in (runStart + 1)..<(runEnd - 1) {
                    copyGroups[ordered[i].id] = .middle
                }
                copyGroups[ordered[runEnd - 1].id] = .trailing
            }
            runStart = runEnd
        }

        return (ordered, pairs, copyGroups)
    }

    /// One section per run of a capture day, in the order the query sorted.
    ///
    /// The items arrive sorted, so one pass is enough and the days come out
    /// in the sort's own direction. `startOfDay` is asked once per day rather
    /// than once per item — at 300,000 items the per-item calendar arithmetic
    /// was a third of a second on its own.
    static func daySections(_ items: [Asset]) -> [SectionInfo] {
        let calendar = Calendar.current
        var sections: [SectionInfo] = []
        var day: (start: Date, end: Date)?
        var runStart = 0
        var current: Section?

        // A run, not a key: a day that somehow came round twice would get a
        // second header rather than having its items moved out of the order
        // the query gave them. It cannot happen for dated runs, which arrive
        // sorted — and unlike the diffable snapshot this replaces, where a
        // repeated section identifier was a crash, a repeat here is harmless.
        func close(at end: Int) {
            guard let section = current, end > runStart else { return }
            sections.append(SectionInfo(section: section, title: title(for: section), range: runStart..<end))
        }

        for (index, item) in items.enumerated() {
            let section: Section
            if let date = item.captureDate?.date {
                if let known = day, known.start <= date, date < known.end {
                    section = .day(known.start)
                } else {
                    let start = calendar.startOfDay(for: date)
                    let end = calendar.date(byAdding: .day, value: 1, to: start) ?? start
                    day = (start, end)
                    section = .day(start)
                }
            } else {
                section = .undated
            }
            if section != current {
                close(at: index)
                runStart = index
                current = section
            }
        }
        close(at: items.count)
        return sections
    }

    private static func title(for section: Section) -> String {
        switch section {
        case .day(let day):
            // The weekday is what makes a shoot's days tellable apart at a
            // glance.
            return day.formatted(.dateTime.weekday(.wide).day().month(.wide).year())
        case .undated:
            return String(localized: "No date yet")
        case .all:
            return ""
        }
    }
}
