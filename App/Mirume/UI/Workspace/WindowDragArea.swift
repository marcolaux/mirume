import AppKit
import SwiftUI

/// Empty-space drag region for a titleless `.fullSizeContentView` window.
///
/// Placed behind spacers in top bars (`LeafTabBarView`, `GridHeaderBar`) so
/// dragging empty bar space moves the window and double-clicking respects the
/// system title-bar double-click action (Zoom / Minimize), without stealing
/// clicks from controls sitting in front of it.
struct WindowDragArea: NSViewRepresentable {
    func makeNSView(context: Context) -> DragNSView {
        DragNSView()
    }

    func updateNSView(_ nsView: DragNSView, context: Context) {}

    final class DragNSView: NSView {
        override var mouseDownCanMoveWindow: Bool { true }

        override func mouseDown(with event: NSEvent) {
            guard let window else {
                super.mouseDown(with: event)
                return
            }
            if event.clickCount == 2 {
                let action = UserDefaults.standard.string(forKey: "AppleActionOnDoubleClick") ?? "Maximize"
                switch action {
                case "Minimize":
                    window.performMiniaturize(nil)
                case "None":
                    break
                default:
                    window.performZoom(nil)
                }
                return
            }
            window.performDrag(with: event)
        }
    }
}
