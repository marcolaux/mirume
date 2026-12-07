import Foundation
import MirumeCore

/// Arranges sources that share a parent folder under it, for the Folders
/// face's sidebar. Pure: built from the source URLs alone, never the disk.
///
/// The rules:
/// - A group exists where two or more sources meet, at their lowest common
///   ancestor. Groups nest: `/V/NAS/P/2024/a`, `/V/NAS/P/2024/b` and
///   `/V/NAS/P/2025` give `P` holding `2024` (holding `a`, `b`) and `2025`.
/// - A group is never at `/` or a top-level folder (`/Volumes`, `/Users`):
///   its path needs at least two components. A volume root such as
///   `/Volumes/NAS` is fine. Sources that meet only above that stay top-level.
/// - A source with no sibling stays a plain top-level entry.
/// - A source inside another source is left exactly as it was — a flat
///   top-level entry — and takes no part in grouping; the library already
///   files its files under the deepest root, and a group row named like a
///   source would only confuse.
/// - Order follows the input: an entry sits where its first source did.
/// - Comparison is on standardised path components, so trailing slashes and
///   `..` do not matter; it is case-sensitive.
public enum SourceGrouping {
    public struct Input: Sendable, Equatable {
        public var id: RootID
        public var url: URL
        public var displayName: String

        public init(id: RootID, url: URL, displayName: String) {
            self.id = id
            self.url = url
            self.displayName = displayName
        }
    }

    public struct Group: Sendable, Equatable, Identifiable {
        /// The group folder's full standardised path; what expansion is keyed by.
        public var id: String { path }
        public var path: String
        /// Relative to the enclosing group (its own last component at top level).
        public var name: String
        public var entries: [Entry]
        /// Every source inside, nested groups included, in order.
        public var memberIDs: [RootID] {
            entries.flatMap { entry -> [RootID] in
                switch entry {
                case .source(let id, _): [id]
                case .group(let group): group.memberIDs
                }
            }
        }
    }

    public enum Entry: Sendable, Equatable {
        /// `label` is what the row shows: the source's own name when the user
        /// gave it one, else (inside a group) its path relative to the group.
        case source(id: RootID, label: String)
        case group(Group)
    }

    /// Fewest path components a group may have: `["/", "Volumes", "NAS"]`.
    static let minimumGroupDepth = 3

    public static func arrange(_ inputs: [Input]) -> [Entry] {
        let items = inputs.enumerated().map { Item(order: $0.offset, input: $0.element) }
        // Sources that contain another source are not grouped, and neither are
        // the ones inside them.
        let nested = Set(items.filter { item in
            items.contains { other in other.order != item.order && other.isStrictlyBelow(item) }
        }.map(\.order)).union(items.filter { item in
            items.contains { other in item.isStrictlyBelow(other) }
        }.map(\.order))
        let plain = items.filter { !nested.contains($0.order) }

        var placed: [(order: Int, entry: Entry)] = items.filter { nested.contains($0.order) }
            .map { ($0.order, .source(id: $0.input.id, label: $0.input.displayName)) }
        placed += arrange(plain, at: 0, enclosing: 0)
        return placed.sorted { $0.order < $1.order }.map(\.entry)
    }

    // MARK: - Internals

    private struct Item {
        let order: Int
        let input: Input
        let components: [String]

        init(order: Int, input: Input) {
            self.order = order
            self.input = input
            self.components = input.url.lexicalPathComponents
        }

        func isStrictlyBelow(_ other: Item) -> Bool {
            components.count > other.components.count && components.starts(with: other.components)
        }
    }

    /// `items` all share their first `depth` components; `enclosing` is how
    /// many of those belong to the group they are shown in.
    private static func arrange(_ items: [Item], at depth: Int, enclosing: Int) -> [(order: Int, entry: Entry)] {
        var partitions: [(key: String?, items: [Item])] = []
        for item in items {
            let key = item.components.count > depth ? item.components[depth] : nil
            if let key, let index = partitions.firstIndex(where: { $0.key == key }) {
                partitions[index].items.append(item)
            } else {
                partitions.append((key, [item]))
            }
        }

        var result: [(order: Int, entry: Entry)] = []
        for partition in partitions {
            let group = partition.items
            func flat() -> [(order: Int, entry: Entry)] {
                group.map { ($0.order, .source(id: $0.input.id, label: label($0, enclosing: enclosing))) }
            }
            guard group.count > 1, partition.key != nil else {
                result += flat()
                continue
            }
            // Where these sources part ways.
            var common = depth + 1
            while let first = group.first, group.allSatisfy({
                $0.components.count > common && $0.components[common] == first.components[common]
            }) { common += 1 }
            // Identical paths: nothing to group by.
            if group.allSatisfy({ $0.components.count == common }) {
                result += flat()
                continue
            }
            if common >= minimumGroupDepth {
                let path = NSString.path(withComponents: Array(group[0].components.prefix(common)))
                // Top level: the folder's own name. Inside a group: the path
                // from it, so `2024/Trip` where `2024` holds nothing else.
                let name = group[0].components[max(enclosing, common - 1)..<common]
                    .joined(separator: "/")
                let entries = arrange(group, at: common, enclosing: common).sorted { $0.order < $1.order }
                result.append((group.map(\.order).min() ?? 0, .group(Group(
                    path: path, name: name, entries: entries.map(\.entry)))))
            } else {
                // Too shallow to name a group: whatever groups form below show
                // at this level instead.
                result += arrange(group, at: common, enclosing: enclosing)
            }
        }
        return result
    }

    private static func label(_ item: Item, enclosing: Int) -> String {
        let name = item.input.displayName
        let own = item.components.last ?? ""
        // A name the user chose wins; the default is the folder's own name,
        // which reads better as the path inside the group.
        guard enclosing > 0, name == own else { return name }
        let relative = item.components[enclosing...].joined(separator: "/")
        return relative.isEmpty ? name : relative
    }
}
