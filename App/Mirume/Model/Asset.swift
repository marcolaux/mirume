import MirumeDB

/// One item in the grid, joined and ready to render.
///
/// Aliased because `GridItem` is also a SwiftUI layout type and the collision
/// is unavoidable in any file that imports both. `Asset` is the app's own word
/// for it anyway — the library layer names the type after the query that
/// produces it, the UI names it after the thing on screen.
typealias Asset = MirumeDB.GridItem
