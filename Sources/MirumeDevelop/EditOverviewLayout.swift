import CoreGraphics

/// The top of the Edit panel: the histogram and the Navigator side by side, each
/// foldable. The app has no test target, which is why the sizes live here beside
/// `ChromeWake` and `DocumentSizing`.
///
/// Open together they are two columns of one height, so their edges line up. Alone,
/// one takes the panel's width at the height it has always had by itself, so folding
/// the other gives it width without moving the tools below any more than it must.
public struct EditOverviewLayout: Sendable, Equatable {
    /// The graph alone; the zone strip sits under it. Nil when folded.
    public let histogramHeight: CGFloat?
    /// The picture only; the Fit and 100% row sits under it. Nil when folded.
    public let navigatorCanvasHeight: CGFloat?

    /// The Fit and 100% row under the Navigator's picture, and the gap above it.
    public static let navigatorControlsHeight: CGFloat = 26

    /// The zone strip under the histogram (eleven chips, each under the part
    /// of the histogram that is its zone), and the gap above it.
    public static let zoneStripHeight: CGFloat = 14
    public static let zoneStripGap: CGFloat = 3

    public init(histogramOpen: Bool, navigatorOpen: Bool) {
        switch (histogramOpen, navigatorOpen) {
        case (true, true):
            navigatorCanvasHeight = 70
            // The histogram and its zone strip together are as high as the
            // Navigator's picture and its row.
            histogramHeight = 70 + Self.navigatorControlsHeight - Self.zoneStripHeight - Self.zoneStripGap
        case (true, false):
            histogramHeight = 70
            navigatorCanvasHeight = nil
        case (false, true):
            histogramHeight = nil
            navigatorCanvasHeight = 96
        case (false, false):
            histogramHeight = nil
            navigatorCanvasHeight = nil
        }
    }
}
