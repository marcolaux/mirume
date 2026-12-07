import Foundation
import GRDB
import MirumeCore

extension LibraryDatabase {
    /// Everything needed to paint a saved project, in one call.
    ///
    /// This is the sub-500 ms reopen path: membership and view state come from
    /// the project document, and everything shown — capture dates, ratings,
    /// camera models, thumbnail keys — is joined from the local library. No
    /// filesystem access, no directory enumeration, no network. Reconciliation
    /// happens afterwards and never blocks the grid.
    public func restore(_ document: ProjectDocument) async throws -> RestoredProject {
        let viewState = try await document.viewState()
        let membership = try await document.membershipSet()
        let roots = try await document.roots()
        let collections = try await document.collections()

        // A selection pointing at a collection that has since been deleted is
        // treated as no selection. Honouring it would resolve to an empty member
        // set and paint an empty grid with no visible reason — the "where did my
        // photos go" failure, arrived at through stale state.
        var selectedMembers: Set<AssetID>?
        if let selected = viewState.selectedCollection, collections.contains(where: { $0.id == selected }) {
            selectedMembers = Set(try await document.collectionMembers(selected))
        }

        // Bound for this one fetch and let go: this call hands back items, not
        // a live query. A failure only leaves a scope for the next open to clear.
        let scope = try await bindMembership(membership)
        let query = viewState.gridQuery(membership: scope, collectionAssets: selectedMembers)
        let items = try await items(query)
        try await releaseMembership(scope)
        return RestoredProject(
            items: items,
            viewState: viewState,
            roots: roots,
            collections: collections,
            selectedCollectionMembers: selectedMembers,
            workspace: try await document.workspace(),
            blockedBy: document.blockedBy
        )
    }

    /// Recomputes a project's membership from the library's current view of its
    /// roots, and stores it in the document.
    ///
    /// Run after a scan. Membership is materialized rather than re-derived on
    /// open because deriving it means enumerating the roots, and enumerating a
    /// NAS is the thing the whole reopen path exists to avoid.
    ///
    /// Files whose roots are no longer in the project drop out; files marked
    /// missing stay, because a missing file is still a member and only the
    /// user removes members.
    public func materializeMembership(
        for document: ProjectDocument,
        sort: GridSort = .captureDate()
    ) async throws {
        let roots = try await document.roots()
        guard !roots.isEmpty else {
            try await document.setMembership([])
            return
        }
        let query = GridQuery(
            scope: GridScope(roots: Set(roots.map(\.id))),
            filter: GridFilter(),
            sort: sort
        )
        try await document.setMembership(try await itemIDs(query, includingBinned: true))
    }
}
