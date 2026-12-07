import AppKit
import Observation
import SwiftUI

/// Where the viewer is looking, for the Navigator: the visible part of the
/// picture as a normalised rectangle, and the zoom.
///
/// Its own small observable, so a scroll or pinch invalidates the Navigator
/// and nothing else. `MediaScrollView` publishes into it once per run-loop
/// turn at most, never from inside a layout pass.
@MainActor
@Observable
final class ViewportModel {
    /// The visible part of the document, 0…1, origin top-left.
    private(set) var visible = CGRect(x: 0, y: 0, width: 1, height: 1)
    /// 100 is one picture pixel per screen pixel.
    private(set) var zoomPercent = 100.0
    /// A viewer is showing a picture. False over the grid.
    private(set) var isActive = false

    @ObservationIgnored private weak var scrollView: MediaScrollView?
    /// Set by the viewer; fit and 100% go through its zoom state.
    @ObservationIgnored weak var viewer: ViewerModel?

    func attach(_ view: MediaScrollView) {
        scrollView = view
        isActive = true
    }

    func detach(_ view: MediaScrollView) {
        guard scrollView === view else { return }
        scrollView = nil
        isActive = false
        visible = CGRect(x: 0, y: 0, width: 1, height: 1)
    }

    func update(visible: CGRect, zoomPercent: Double) {
        func close(_ a: CGRect, _ b: CGRect) -> Bool {
            abs(a.minX - b.minX) < 0.0005 && abs(a.minY - b.minY) < 0.0005
                && abs(a.width - b.width) < 0.0005 && abs(a.height - b.height) < 0.0005
        }
        if !close(visible, self.visible) { self.visible = visible }
        if abs(zoomPercent - self.zoomPercent) > 0.05 { self.zoomPercent = zoomPercent }
    }

    /// Centres the viewer on a point of the picture (0…1, origin top-left).
    func pan(toCenter point: CGPoint) {
        scrollView?.scroll(toNormalizedCenter: point)
    }

    func fit() {
        guard let viewer else { return }
        // The viewer's own state may say "fit" while a pinch has left it
        // magnified, so a reset is what makes the request unambiguous.
        viewer.resetZoom()
    }

    func actualSize() {
        guard let viewer else { return }
        viewer.resetZoom()
        viewer.toggleZoom()
    }
}
