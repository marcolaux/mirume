import Foundation

/// Folders handed to the app from outside: Finder's "Open With", a drop on the
/// Dock icon, `open -a Mirume /some/shoot`.
///
/// A relay rather than a direct call because `application(_:open:)` can fire
/// before the window's model exists — at launch it arrives ahead of the first
/// scene — and dropping those URLs on the floor would make opening the app by
/// dropping a folder on it silently do nothing.
@MainActor
final class OpenRequests {
    static let shared = OpenRequests()

    private var pending: [URL] = []
    private var deliver: (([URL]) -> Void)?

    private init() {}

    func receive(_ urls: [URL]) {
        guard !urls.isEmpty else { return }
        if let deliver {
            deliver(urls)
        } else {
            pending.append(contentsOf: urls)
        }
    }

    private var pendingSelections: [(names: Set<String>, folder: URL)] = []
    private var deliverSelection: ((Set<String>, URL) -> Void)?

    /// Exactly these files of one folder, by path relative to it — another
    /// Immich user's photos the account can see, and nothing else of theirs.
    func receive(selection names: Set<String>, in folder: URL) {
        guard !names.isEmpty else { return }
        if let deliverSelection {
            deliverSelection(names, folder)
        } else {
            pendingSelections.append((names, folder))
        }
    }

    func routeSelections(to deliver: @escaping (Set<String>, URL) -> Void) {
        deliverSelection = deliver
        let backlog = pendingSelections
        pendingSelections.removeAll()
        for item in backlog { deliver(item.names, item.folder) }
    }

    /// Installs the destination and flushes anything that arrived before it.
    func route(to deliver: @escaping ([URL]) -> Void) {
        self.deliver = deliver
        guard !pending.isEmpty else { return }
        let backlog = pending
        pending.removeAll()
        deliver(backlog)
    }
}
