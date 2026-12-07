import AppKit
import MirumeCore
import MirumeDB
import Observation
import SwiftUI

// Photos and folders dragged in from Finder (or any app that drags file URLs)
// over a window's panes: two large zones over the whole content column, the
// import session on the left and adding in place on the right. Whichever half
// the pointer is over lights up, and letting go there is the choice — no
// dialog afterwards. Tab and image drags of our own never reach this: the
// receiver hands them to `WorkspaceDropController` first.

/// What the overlay shows, written by `FinderDropController`.
@MainActor
@Observable
final class FinderDropState {
    var isVisible = false
    /// The zone under the pointer.
    var hovered: AddMode?
}

/// The overlay itself. Draws only; the receiver beneath it takes the drag.
struct FinderDropOverlay: View {
    let state: FinderDropState

    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        ZStack {
            if state.isVisible {
                Rectangle()
                    .fill(.ultraThinMaterial)
                    .overlay(Color.black.opacity(0.08))
                    .transition(.opacity)

                // Spacing 0: the two zones stay two shapes, never melting
                // into one where they come close.
                GlassEffectContainer(spacing: 0) {
                    HStack(spacing: 18) {
                        ForEach(AddMode.allCases) { mode in
                            FinderDropZone(mode: mode, isActive: state.hovered == mode)
                        }
                    }
                }
                .padding(28)
                .frame(maxWidth: 980, maxHeight: 560)
                .transition(reduceMotion ? .opacity : .opacity.combined(with: .scale(scale: 0.96)))
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .animation(reduceMotion ? nil : .smooth(duration: 0.2), value: state.isVisible)
        .animation(reduceMotion ? nil : .snappy(duration: 0.16), value: state.hovered)
        .allowsHitTesting(false)
    }
}

/// One zone: a big symbol and two or three words.
private struct FinderDropZone: View {
    let mode: AddMode
    let isActive: Bool

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: 28, style: .continuous)
        VStack(spacing: 16) {
            Image(systemName: mode.systemImage)
                .font(.system(size: 64, weight: .regular))
                .symbolRenderingMode(.hierarchical)
                .symbolEffect(.bounce, value: isActive)
                .frame(height: 76)
            Text(mode.title)
                .font(.title2.weight(.semibold))
                .lineLimit(1)
                .minimumScaleFactor(0.7)
        }
        .padding(24)
        .foregroundStyle(isActive ? Color.accentColor : Color.primary.opacity(0.62))
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .glassEffect(
            .regular.tint(isActive ? Color.accentColor.opacity(0.22) : nil),
            in: shape
        )
        .overlay {
            shape.strokeBorder(
                isActive ? Color.accentColor : Color.primary.opacity(0.16),
                style: StrokeStyle(lineWidth: isActive ? 2.5 : 1.5, dash: isActive ? [] : [9, 7])
            )
        }
        .shadow(color: isActive ? Color.accentColor.opacity(0.32) : .clear, radius: 22)
        .scaleEffect(isActive ? 1.0 : 0.97)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(isActive ? .isSelected : [])
    }
}

/// Hosts the overlay over the panes without taking a click, a scroll or a
/// drag of its own.
final class FinderDropOverlayHost: NSHostingView<FinderDropOverlay> {
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
}

/// One window's handling of a Finder drop over its panes: which zone the
/// pointer is over, the overlay, and the add.
///
/// A view inside a pane that takes file drops of its own — the Develop
/// panel's reference well over the viewer — keeps them: while the pointer is
/// over a spot it accepts, the drag is handed to it and the overlay steps
/// aside.
@MainActor
final class FinderDropController {
    private let workspace: WorkspaceController
    private weak var receiver: NSView?
    /// The panes, under the receiver, searched for a view of their own that
    /// takes the drop.
    private weak var panes: NSView?
    private let state: FinderDropState
    private weak var host: NSView?
    private var hideWork: Task<Void, Never>?
    /// The pane view the drag is handed to right now, if any.
    private weak var forwarded: NSView?
    /// The drag the URLs were read for: read once per drag, not per move.
    private var urlsSequence: Int?
    private var urls: [URL] = []

    init(workspace: WorkspaceController, receiver: NSView, panes: NSView, state: FinderDropState, host: NSView) {
        self.workspace = workspace
        self.receiver = receiver
        self.panes = panes
        self.state = state
        self.host = host
        host.isHidden = true
    }

    /// File URLs and none of our own drag types: something from Finder.
    static func isFinderDrag(_ info: any NSDraggingInfo) -> Bool {
        let types = info.draggingPasteboard.types ?? []
        guard types.contains(.fileURL) else { return false }
        return !types.contains(where: NSPasteboard.PasteboardType.workspaceDragTypes.contains)
    }

    func update(_ info: any NSDraggingInfo) -> NSDragOperation {
        if let operation = forward(info) {
            hideOverlay()
            return operation
        }
        let urls = fileURLs(in: info)
        guard !urls.isEmpty else {
            clear()
            return []
        }
        // A project or a style file opens rather than adds: no zones for it.
        guard urls.contains(where: Self.isMedia) else {
            clear()
            return .generic
        }
        let mode = zone(at: info.draggingLocation)
        show()
        if state.hovered != mode { state.hovered = mode }
        // The session's photos will be copied by its import; in place
        // nothing ever is, so no badge says it would be.
        return mode == .importSession ? .copy : .generic
    }

    /// The drag left, ended or was dropped.
    func clear(_ info: (any NSDraggingInfo)? = nil) {
        if let forwarded {
            (forwarded as any NSDraggingDestination).draggingExited?(info)
        }
        forwarded = nil
        urlsSequence = nil
        urls = []
        hideOverlay()
    }

    private func hideOverlay() {
        guard state.isVisible || state.hovered != nil else { return }
        state.isVisible = false
        state.hovered = nil
        hideWork?.cancel()
        // After the fade, so nothing sits over the panes outside a drag.
        hideWork = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(300))
            guard !Task.isCancelled, let self, !self.state.isVisible else { return }
            self.host?.isHidden = true
        }
    }

    func perform(_ info: any NSDraggingInfo) -> Bool {
        if let forwarded {
            let inner = forwarded as any NSDraggingDestination
            self.forwarded = nil
            defer { clear() }
            guard inner.prepareForDragOperation?(info) ?? true else { return false }
            let done = inner.performDragOperation?(info) ?? false
            inner.concludeDragOperation?(info)
            return done
        }
        defer { clear() }
        let urls = fileURLs(in: info)
        guard !urls.isEmpty else { return false }
        let others = urls.filter { !Self.isMedia($0) }
        let media = urls.filter(Self.isMedia)
        // Projects and styles go the way Open With sends them.
        if !others.isEmpty { OpenRequests.shared.receive(others) }
        guard !media.isEmpty else { return !others.isEmpty }
        workspace.project.add(media, mode: zone(at: info.draggingLocation))
        return true
    }

    // MARK: - Helpers

    private func show() {
        hideWork?.cancel()
        hideWork = nil
        host?.isHidden = false
        if !state.isVisible { state.isVisible = true }
    }

    /// The half the pointer is over: the session on the left, in place on
    /// the right, in the order the overlay draws them.
    private func zone(at windowPoint: NSPoint) -> AddMode {
        guard let receiver else { return .inPlace }
        let point = receiver.convert(windowPoint, from: nil)
        let leftFirst = receiver.userInterfaceLayoutDirection == .leftToRight
        let isLeft = point.x < receiver.bounds.midX
        return isLeft == leftFirst ? .importSession : .inPlace
    }

    private func fileURLs(in info: any NSDraggingInfo) -> [URL] {
        if urlsSequence == info.draggingSequenceNumber { return urls }
        let objects = info.draggingPasteboard.readObjects(
            forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]
        ) ?? []
        urls = objects.compactMap { $0 as? URL }
        urlsSequence = info.draggingSequenceNumber
        return urls
    }

    /// Hands the drag to a pane view that takes file drops and wants this
    /// one here. Nil when none does, and the overlay is the answer.
    private func forward(_ info: any NSDraggingInfo) -> NSDragOperation? {
        let target = innerTarget(at: info.draggingLocation)
        if let current = forwarded, current !== target {
            (current as any NSDraggingDestination).draggingExited?(info)
            forwarded = nil
        }
        guard let target else { return nil }
        let destination = target as any NSDraggingDestination
        let operation: NSDragOperation
        if forwarded === target {
            operation = destination.draggingUpdated?(info) ?? []
        } else {
            operation = destination.draggingEntered?(info) ?? []
            forwarded = target
        }
        guard operation.isEmpty else { return operation }
        // It takes files, but not here: ours again.
        destination.draggingExited?(info)
        forwarded = nil
        return nil
    }

    /// The deepest view under the point, or one of its ancestors within the
    /// panes, that is registered for file URLs.
    private func innerTarget(at windowPoint: NSPoint) -> NSView? {
        guard let panes, let superview = panes.superview else { return nil }
        var view = panes.hitTest(superview.convert(windowPoint, from: nil))
        while let current = view, current !== panes {
            if current.registeredDraggedTypes.contains(.fileURL) { return current }
            view = current.superview
        }
        return nil
    }

    /// Anything but the app's own documents. Folders always count; what a
    /// folder holds is the scan's to judge.
    private static func isMedia(_ url: URL) -> Bool {
        let ext = url.pathExtension.lowercased()
        return ext != ProjectDocument.fileExtension.lowercased() && ext != StyleFile.fileExtension.lowercased()
    }
}
