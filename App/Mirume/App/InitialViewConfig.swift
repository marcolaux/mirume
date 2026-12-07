import MirumeCore
import MirumeDB

/// Where a new library window starts looking, instead of where its project's
/// saved view state says: "Open in New Window" from the sidebar, the grid or
/// the filmstrip, and every window a relaunch restores from `session.json`.
///
/// A plain value taken from the source window at the moment of asking, so the
/// new window follows nothing the source does afterwards. Applied once, by
/// `WorkspaceController.start`, before the first items observation; the window
/// chrome fields by `LibraryWindowController` as it builds the window.
struct InitialViewConfig {
    /// The viewer to open once the items it names are in the list.
    struct Viewer {
        var primaryID: AssetID
        /// Two or more confine the arrows to these, as `Space` on a
        /// multi-selection does; otherwise empty, and they walk the scope.
        var restriction: Set<AssetID> = []
    }

    var sidebarSelection: Set<SidebarRow>
    var filter: GridFilter
    var sort: GridSort
    /// Nil shows the grid.
    var viewer: Viewer?
    /// The grid's selection. Only applied with no viewer: the viewer selects
    /// what it opens on.
    var selection: Set<AssetID> = []
    /// The item at the top of the grid's viewport. Only applied with no viewer.
    var scrollAnchor: AssetID? = nil

    // Window chrome. Nil keeps what a new window gets anyway.
    var sidebarVisible: Bool? = nil
    var inspectorVisible: Bool? = nil
    /// `InspectorMode`'s raw value, `"info"` or `"edit"`.
    var inspectorMode: String? = nil
    var gridCellWidth: Double? = nil
}
