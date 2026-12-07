import Foundation

/// The decisions behind a remembered project that cannot be opened
/// (docs/PROJECTS-AND-ACCOUNT-PLAN.md, Part 3): why it is missing, and
/// whether a file the user located is that project. Pure, so it is tested
/// here; the app does the file-system calls and asks.
public enum ProjectLocate {
    /// Why a remembered project's file is not where it was.
    public enum Absence: Equatable, Sendable {
        /// The path's volume is there, the file is not: renamed, moved or
        /// deleted.
        case notFound
        /// The path is on a volume that is not mounted — a NAS asleep or
        /// unplugged. Nothing is known about the file itself.
        case volumeUnmounted(volumeName: String)
    }

    /// The mount point `url` depends on, when it is under `/Volumes`: the
    /// first component after it. Nil for anything else — the startup disk,
    /// a home folder — whose volume is always mounted.
    ///
    /// A share mounted somewhere else (NFS under the home folder) is not
    /// recognised and reads as "not found", which is the honest answer
    /// available without asking the system about a path that is not there.
    public static func volumeMountPoint(of url: URL) -> URL? {
        let components = url.standardizedFileURL.pathComponents
        guard components.count > 3, components[0] == "/", components[1] == "Volumes" else { return nil }
        return URL(filePath: "/Volumes/\(components[2])", directoryHint: .isDirectory)
    }

    /// Why `url`, which the caller found absent, is absent.
    ///
    /// - Parameter mountPointExists: the caller's check of
    ///   `volumeMountPoint(of: url)`; ignored when that is nil.
    public static func absence(of url: URL, mountPointExists: Bool) -> Absence {
        guard let mountPoint = volumeMountPoint(of: url), !mountPointExists else { return .notFound }
        return .volumeUnmounted(volumeName: mountPoint.lastPathComponent)
    }

    /// Whether an opened document is the project a history row names.
    public enum Match: Equatable, Sendable {
        case same
        /// Another project: its own id, not the row's.
        case different
        /// No id to compare (read-only, never opened writably by a build
        /// that mints ids). Never treated as a match.
        case unverifiable
    }

    public static func match(found: UUID?, expected: UUID) -> Match {
        guard let found else { return .unverifiable }
        return found == expected ? .same : .different
    }
}

/// Menu titles for remembered projects, Finder's way: a name shared by two
/// entries gets its folder appended, so two "Trip"s in different folders
/// can be told apart. Unique names stay bare.
public enum ProjectMenuTitles {
    /// - Parameter entries: display name and absolute path, in menu order.
    /// - Returns: one title per entry, in the same order.
    public static func titles(for entries: [(name: String, path: String)]) -> [String] {
        let nameCounts = Dictionary(entries.map { ($0.name, 1) }, uniquingKeysWith: +)
        let folderTitles = entries.map { entry in
            nameCounts[entry.name, default: 0] > 1
                ? "\(entry.name) — \(folder(of: entry.path).lastPathComponent)"
                : entry.name
        }
        // Same name in two folders that share a name too: the folder's
        // whole path is what tells them apart.
        let titleCounts = Dictionary(folderTitles.map { ($0, 1) }, uniquingKeysWith: +)
        return zip(entries, folderTitles).map { entry, title in
            titleCounts[title, default: 0] > 1
                ? "\(entry.name) — \((entry.path as NSString).deletingLastPathComponent)"
                : title
        }
    }

    private static func folder(of path: String) -> URL {
        URL(filePath: path).deletingLastPathComponent()
    }
}

/// What the sidebar's project switcher lists, in order: the untitled
/// session first when it is not the open project, then the history,
/// newest first, capped. Pure, so the order, the cap and the check mark are
/// tested; the app turns rows into menu items.
public enum ProjectSwitcherMenu {
    public static let historyLimit = 15

    public struct Row: Equatable, Sendable {
        public enum Kind: Equatable, Sendable {
            /// The app's own unnamed session; the caller supplies its title.
            case untitled
            /// `history[index]`, carried rather than inferred from position,
            /// so the caller never pairs a row with the wrong entry.
            case project(index: Int, title: String)
        }

        public var kind: Kind
        public var isChecked: Bool

        public init(kind: Kind, isChecked: Bool) {
            self.kind = kind
            self.isChecked = isChecked
        }
    }

    /// - Parameters:
    ///   - history: id, display name and path, newest first.
    ///   - openID: the open document's id; nil when it has none.
    ///   - openPath: the open document's path, for a document without an
    ///     id, which can only be recognised by where it is.
    ///   - openIsUntitled: the untitled session is what is open.
    public static func rows(
        history: [(id: UUID, name: String, path: String)],
        openID: UUID?,
        openPath: String?,
        openIsUntitled: Bool
    ) -> [Row] {
        let shown = Array(history.prefix(historyLimit))
        let titles = ProjectMenuTitles.titles(for: shown.map { (name: $0.name, path: $0.path) })
        var rows: [Row] = []
        if !openIsUntitled {
            rows.append(Row(kind: .untitled, isChecked: false))
        }
        for (index, entry) in shown.enumerated() {
            let isOpen = !openIsUntitled
                && (openID.map { $0 == entry.id } ?? (openPath == entry.path))
            rows.append(Row(kind: .project(index: index, title: titles[index]), isChecked: isOpen))
        }
        return rows
    }
}
