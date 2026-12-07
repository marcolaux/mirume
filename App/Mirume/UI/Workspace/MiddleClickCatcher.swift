import AppKit
import SwiftUI

/// A middle click on a SwiftUI view, which SwiftUI has no gesture for.
///
/// Laid *over* its content and transparent to everything else: it only
/// answers the hit test while the event being routed is the middle button, so
/// clicks, drags, hovering and the context menu reach the view underneath.
struct MiddleClickCatcher: NSViewRepresentable {
    let action: () -> Void

    func makeNSView(context: Context) -> CatcherView {
        let view = CatcherView()
        view.action = action
        return view
    }

    func updateNSView(_ view: CatcherView, context: Context) {
        view.action = action
    }

    final class CatcherView: NSView {
        var action: () -> Void = {}

        override func hitTest(_ point: NSPoint) -> NSView? {
            guard let event = NSApp.currentEvent,
                  event.type == .otherMouseDown || event.type == .otherMouseUp,
                  event.buttonNumber == 2
            else { return nil }
            return super.hitTest(point)
        }

        /// Taken, so that the matching release comes here.
        override func otherMouseDown(with event: NSEvent) {
            guard event.buttonNumber == 2 else {
                super.otherMouseDown(with: event)
                return
            }
        }

        /// On release, over the view the press was in: a press that was
        /// dragged away is not a click.
        override func otherMouseUp(with event: NSEvent) {
            guard event.buttonNumber == 2 else {
                super.otherMouseUp(with: event)
                return
            }
            if bounds.contains(convert(event.locationInWindow, from: nil)) {
                action()
            }
        }
    }
}
