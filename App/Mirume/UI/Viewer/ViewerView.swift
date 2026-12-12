import AppKit
import MirumeCore
import MirumeDB
import MirumeDevelop
import SwiftUI

/// What the library window may ask of its mounted viewer about the keyboard.
///
/// `.onKeyPress` hears a key only while SwiftUI's focus is on the viewer, and
/// ordinary things move it away: a committed number field, a picker or menu in
/// the Edit panel, another window. `Esc` must not depend on that, so the window
/// controller takes it from AppKit and calls in here
/// (`LibraryWindowController`, "The viewer's keyboard"). The view sets both
/// while it is mounted and clears them as it leaves.
@MainActor
final class ViewerKeyboard {
    /// One press of `Esc`, with its layers.
    var escape: (() -> Void)?
    /// Puts SwiftUI's focus back on the viewer.
    var reclaimFocus: (() -> Void)?
    /// The mounted viewer that set the two hooks. Moving the viewer between
    /// its pane and Focus Mode mounts the new one before or after the old one
    /// leaves — two hosting views, no order between them — so the one
    /// leaving clears only what is still its own.
    private(set) var owner: UUID?

    func bind(owner: UUID, escape: @escaping () -> Void, reclaimFocus: @escaping () -> Void) {
        self.owner = owner
        self.escape = escape
        self.reclaimFocus = reclaimFocus
    }

    /// False when another mount has taken the hooks since: the caller is no
    /// longer the viewer on screen.
    @discardableResult
    func unbind(owner: UUID) -> Bool {
        guard self.owner == owner else { return false }
        self.owner = nil
        escape = nil
        reclaimFocus = nil
        return true
    }
}

/// Where a viewer is shown (docs/TABS-AND-SPLITS-PLAN.md §3.5).
enum ViewerPresentation: Equatable, Sendable {
    /// Inside its tab's pane, under the tab strip (D2, the default): the
    /// toolbar, the sidebars and the window's inspector stay up and live,
    /// and that inspector is this viewer's panel.
    case pane
    /// Full-Window Focus Mode (⇧F): over the whole window, the toolbar
    /// hidden, the traffic lights fading with the pointer, its own floating
    /// panel.
    case fullWindow
}

/// Review, over the grid rather than beside it — in the tab's pane, or over
/// the whole window in Focus Mode (`ViewerPresentation`).
///
/// The grid keeps its state behind this, so `Esc` is a return rather than a
/// rebuild — and it returns to whichever item the user ended on.
struct ViewerView: View {
    let model: ViewerModel
    var presentation: ViewerPresentation = .pane
    /// Whether this viewer's pane is the focused one: it owns the keyboard,
    /// the window's inspector and the hidden cursor. Always true in Focus
    /// Mode, which only ever shows the active tab.
    var isActivePane = true
    /// Leading clearance for the traffic lights and collapsed sidebar chrome
    /// when this pane sits at the window's top-left corner with no tab strip.
    var leadingCornerInset: CGFloat = 0
    /// Trailing clearance for the window's collapsed inspector toggle when
    /// this pane sits at the window's top-right corner with no tab strip.
    var trailingCornerInset: CGFloat = 0
    /// Opens a new tab in this viewer's pane (`⌥`-click passes `true` to
    /// duplicate the current tab).
    var onNewTab: ((_ duplicate: Bool) -> Void)? = nil
    /// Into Focus Mode from a pane, back out of it from the overlay.
    var onToggleFocusMode: (() -> Void)? = nil
    /// The chain button in the pane's top-left corner: link this full view to
    /// a grid pane beside it, so a click there opens the photo here. Nil
    /// hides it — no grid pane to link to, or not in a pane.
    var link: ViewerLinkControl? = nil

    @AppStorage(AppSettings.Key.viewerMuted) private var isMuted = false
    @AppStorage(AppSettings.Key.volume) private var volume = 1.0
    /// What sits behind the picture. A preference rather than a constant: the
    /// surround is part of the judgement, and which surround is right depends
    /// on the work — see `ViewerBackground`.
    @AppStorage(AppSettings.Key.viewerBackground)
    private var backgroundRaw = ViewerBackground.default.rawValue
    /// The model's, not view state: see `ViewerModel.playback`.
    private var playback: VideoPlaybackController { model.playback }
    @FocusState private var isFocused: Bool
    @Environment(DevelopModel.self) private var develop
    @Environment(ViewportModel.self) private var navigatorViewport
    @Environment(LayerEditState.self) private var layerState
    @Environment(\.openWindow) private var openWindow
    /// For `claimPaneKeyboard`: a viewer in a pane takes the window's keys
    /// from the grid under it through the window, which knows the pane's host.
    @Environment(LibraryWindowModels.self) private var windowModels
    /// This mount's claim on the tab's `ViewerKeyboard`.
    @State private var mountID = UUID()
    /// How much of the viewer's own chrome is on screen. See `Chrome`.
    @State private var chrome: Chrome = .hidden
    /// The tool whose keys are being stated over the picture, and the hold
    /// that takes the stating away. Deliberately not `chrome` state: a tool
    /// suppresses the on-picture chrome while it owns the mouse, and the one
    /// thing it must not take down is the mention of its own keys.
    @State private var toolHint: OverlayTool?
    @State private var toolHintTask: Task<Void, Never>?
    /// `t`. A note written over the picture, without opening the panel.
    @State private var showsNotePopover = false
    /// Pinned open, and remembered. See `FilmstripBar`.
    @AppStorage(AppSettings.Key.filmstripPinned) private var filmstripPinned = false
    @AppStorage(AppSettings.Key.filmstripHeight)
    private var filmstripHeight = FilmstripBar.defaultHeight
    /// Which edge the strip sits on. Left is the default: a vertical column
    /// beside the picture is the culling layout — the frames run beside the
    /// one being judged, not under it. Separate stored width, because a drag
    /// on the left strip's inner edge should not have to learn the bottom
    /// strip's height.
    @AppStorage(AppSettings.Key.filmstripEdge) private var filmstripOnLeft = true
    @AppStorage(AppSettings.Key.filmstripWidth)
    private var filmstripWidth = FilmstripBar.defaultWidth
    /// Summoned by pushing the pointer at an edge, and floating over the
    /// picture rather than taking width or height from it. Both go away when
    /// the pointer leaves; neither is remembered.
    @State private var peek = EdgePeek()
    /// What the hover coordinates are relative to. Needed to know where the
    /// edges are, and there is nowhere else to get it.
    @State private var viewport: CGSize = .zero
    /// Fixed rather than draggable, unlike the grid's inspector column. The
    /// viewer's panel floats over the picture instead of taking a column beside
    /// it, so a drag handle on its edge would be one more thing to hit by
    /// accident while reaching for the frame underneath.
    private static let inspectorWidth: CGFloat = 300

    /// The last hover position, so a *stationary* pointer cannot be mistaken
    /// for intent. See the hover handler. A reference box rather than
    /// `@State`: writing state per pointer move re-evaluated this whole body,
    /// and its representable, on every mouse event.
    @State private var lastHoverPoint = HoverPoint()
    /// Watches the pointer over the title-bar band, which `onContinuousHover`
    /// never hears: see `installTitlebarMonitor`.
    @State private var titlebarMonitor: Any?
    /// Weak handle on the window, for `inLiveResize`. The chrome's wake rule
    /// must stay quiet for the whole of a window drag — the picture is moving
    /// under the pointer through no gesture of its own — and AppKit owns that
    /// fact. Reference box: written from AppKit during attachment, read from
    /// closures, neither of which is a view update.
    @State private var windowBox = WindowBox()
    /// Re-armed on every mouse move, so the controls come back on intent and
    /// leave again on their own.
    @State private var idle: Task<Void, Never>?
    /// A paused clip's hold is standing — see `endPausedHold`. A ledger flag,
    /// not a re-derivation: `idle`'s task merely gets cancelled, never
    /// retired, so its nil-ness can say "no clock is running" — `nil` is a
    /// state `idle` reaches once, fresh-minted, and never again — and cannot
    /// say "the last reveal kept the transport". This can, and it is set and
    /// cleared at every site where chrome's fate is decided.
    @State private var pausedHold = false
    /// The same for the pointer itself.
    @State private var cursorIdle: Task<Void, Never>?
    /// Counts out the pause an edge has to be leaned on before it opens.
    @State private var edgeDwell: Task<Void, Never>?
    /// Counts out the grace a peeked panel gets after the pointer leaves it.
    @State private var peekRelease: Task<Void, Never>?
    /// True while a peeked panel is being dragged — resizing the strip, which
    /// moves the pointer outside it on purpose.
    @State private var isDraggingPeek = false
    /// The pointer is over the inspector's handle — the button that pins it.
    ///
    /// The handle sits *left of* the panel, outside the hold zone, so reaching
    /// it reads as leaving and the peek starts closing under the click that
    /// pins it — the click then lands where the button was a moment ago and
    /// the panel is simply gone. Hovering the handle is staying, exactly as
    /// hovering the pin that floats over the film strip's corner is.
    @State private var overInspectorHandle = false

    private var background: ViewerBackground { .resolved(from: backgroundRaw) }

    var body: some View {
        ZStack {
            background.color.ignoresSafeArea(edges: fullWindowEdges)

            if let item = model.current {
                // Columns, not layers. A panel laid over the frame covers the
                // third of it somebody may be judging, and in a viewer whose
                // whole job is showing you what is there, chrome that hides
                // part of the picture is the one thing it must not do. So the
                // panel takes width from the picture instead: what is on
                // screen is all of what is on screen.
                ZStack {
                HStack(spacing: 0) {
                    // Pinned left: a column before the picture. The strip's
                    // material runs the full height under the traffic lights,
                    // the way a macOS sidebar does; the tiles themselves start
                    // clear of them (`FilmstripBar.topInset`).
                    if stripPinned, stripOnLeft {
                        filmstrip
                            .motionTransition(.move(edge: .leading))
                    }
                    VStack(spacing: 0) {
                        picture(for: item)
                        // The library's failure line, here as well: the
                        // window's own sits in the content pane under this
                        // overlay, so a failed rating or move said nothing
                        // while the viewer was up. The same banner, taking
                        // height from the picture rather than covering it,
                        // the way every other bar here does. In a pane the
                        // window's own banner is on screen below it, and
                        // one failure is said once.
                        if presentation == .fullWindow, let message = model.project.failureMessage {
                            FailureBanner(
                                message: message,
                                onLocate: model.project.failureLocateEntry.map { entry in
                                    { model.project.locateProject(for: entry) }
                                },
                                onDismiss: {
                                    model.project.clearFailure()
                                    focusViewer()
                                }
                            )
                        }
                        // Pinned is the whole difference: the strip stops
                        // floating and the picture gives up the height, so
                        // nothing is ever hidden behind it.
                        if stripPinned, !stripOnLeft {
                            filmstrip.motionTransition(.move(edge: .bottom))
                        }
                    }
                    // The status strip, in its title-bar home, centred on
                    // *this column* — the picture — the way a window title is
                    // centred on what it names. Centring on the whole window
                    // drifted off the picture's centre whenever the filmstrip
                    // or the panel took width on either side. It is part of
                    // the title band's row, not of the on-picture chrome: it
                    // fades and returns with the traffic lights and the
                    // corner buttons (`headerVisible`), and the wake rule
                    // (`ChromeWake`) never governs it. While the panel is
                    // open it moves into the panel's header instead: its
                    // home follows the panel, so the same facts are stated in
                    // one place at a time.
                    .overlay(alignment: .top) { statusStrip }
                    .overlay(alignment: .topLeading) { linkControl }
                    // The pinned panel's column, reserved rather than drawn:
                    // the panel itself is the one in the layer above, in
                    // both of its forms. Pinning only makes room for it.
                    // A pane reserves nothing: its panel is the window's.
                    Color.clear
                        .frame(width: embedsInspector && model.showsInspector ? Self.inspectorWidth : 0)
                }
                // The overlay goes on *before* the safe area is ignored, so it
                // is part of what gets expanded. Applied after, it is aligned
                // to the frame SwiftUI still reports — inside the safe area —
                // and the button lands at 58 instead of 26. Both orders compile
                // and only one is right; this cost two builds to find.

                // The peeked forms. Deliberately outside the columns above, so
                // they lie over the picture instead of taking anything from it
                // — which is the whole distinction the pin makes. The peeked
                // left column takes the same full-height material, its tiles
                // inset clear of the corner the same way.
                if peek.filmstrip, !stripPinned, !hidesFilmstripForLink {
                    if stripOnLeft {
                        VStack(spacing: 0) {
                            filmstrip
                            Spacer(minLength: 0)
                        }
                        // Pinned to the leading edge, not left to the outer
                        // `ZStack`'s default: it centres a child whose own
                        // width is only the strip's, and a peeked column
                        // floated mid-picture (the user's report, 2026-10-14).
                        // The `Spacer` spans the height; this spans the
                        // width — the same span the bottom peek's and the
                        // inspector peek's spacers already give their own
                        // slide axis.
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .motionTransition(.move(edge: .leading))
                    } else {
                        VStack(spacing: 0) {
                            Spacer(minLength: 0)
                            filmstrip
                        }
                        // Across the picture only, the way the pinned strip
                        // runs: the pinned panel lies above this layer and
                        // would cover the strip's trailing end, pin included.
                        .padding(.trailing, embedsInspector && model.showsInspector ? Self.inspectorWidth : 0)
                        .motionTransition(.move(edge: .bottom))
                    }
                }
                // The panel, pinned or peeked, as one view. Two views — a
                // column for the pinned form, a layer for the peeked one —
                // made every hand-over between them a removal and an
                // insertion: pinning a peek slid the panel out and back in,
                // and unpinning under the pointer slid it out for the edge
                // dwell to summon it again (the user's review, 2026-10-14).
                // One view only slides when the panel opens or closes; the
                // picture's width is the column above's business.
                if panelIsOpen {
                    HStack(spacing: 0) {
                        Spacer(minLength: 0)
                        inspector(for: item)
                    }
                    .motionTransition(.move(edge: .trailing))
                }
                }
                // Above the peeked panels, not under them. The button that pins
                // the sidebar is the reason you summoned it, and a peek that
                // covers its own pin is a door with the handle on the far side.
                // Applied before `.ignoresSafeArea()`, which is what puts it in
                // the titlebar's band rather than 32 points below it.
                .overlay(alignment: .topTrailing) { cornerControls }
                .ignoresSafeArea(edges: fullWindowEdges)
            }
        }
        // Under Reduce Motion the panels and the strip arrive in place, and
        // the picture takes its new width at once (`ReduceMotion.swift`).
        .motionAnimation(.snappy(duration: ChromeTiming.panelSlide), value: model.showsInspector)
        .motionAnimation(.snappy(duration: ChromeTiming.panelSlide), value: stripPinned)
        .motionAnimation(.snappy(duration: ChromeTiming.panelSlide), value: stripOnLeft)
        .motionAnimation(.snappy(duration: ChromeTiming.panelSlide), value: peek)
        .onChange(of: hidesFilmstripForLink) { _, hides in
            if hides { peek.filmstrip = false }
        }
        .background {
            GeometryReader { proxy in
                Color.clear
                    .onAppear { viewport = proxy.size }
                    .onChange(of: proxy.size) { _, size in viewport = size }
            }
        }
        .background { WindowProbe(box: windowBox) }
        // An inactive pane's viewer is in no position to hold a hidden cursor
        // or the keys: the pointer may be over it on its way somewhere else.
        .onChange(of: isActivePane) { _, active in
            guard !active else { return }
            cursorIdle?.cancel()
            model.setPointerIdle(false)
        }
        // Movement is the only thing that brings the controls back — the
        // pointer is over an AppKit layer, not a SwiftUI button, so hover is
        // the only signal there is.
        .onContinuousHover { phase in
            switch phase {
            case .active(let point):
                // Real movement only. SwiftUI re-emits a hover position when
                // the content under a stationary pointer changes, which is
                // exactly what happens on every navigation — and treating that
                // as intent is how the controls came back on every frame.
                //
                // The *first* position after a mount is the same lie told a
                // different way: opening the viewer under a pointer that has
                // not moved in a minute emits one, and with nothing to compare
                // it against it read as intent, so every clip opened with its
                // transport already unrolled. One observation is a baseline,
                // never a movement; a hand that is actually moving sends
                // another within the millisecond.
                guard let last = lastHoverPoint.value else {
                    lastHoverPoint.value = point
                    return
                }
                if abs(point.x - last.x) < 1, abs(point.y - last.y) < 1 { return }
                lastHoverPoint.value = point
                // Every move re-arms or disarms the idle clock by what the
                // pointer is *on*: resting on the picture is what earns the
                // hidden cursor; resting anywhere else — the strip, the panel,
                // the band — is working, and a cursor that vanished under a
                // hand resting on its work would be the tool lying still.
                if cursorIdleCounts(at: point) {
                    hideCursorWhenIdle(whileOver: point)
                } else {
                    cursorIdle?.cancel()
                    model.setPointerIdle(false)
                    // Whatever the pointer is working now, it stopped working
                    // the picture: a paused clip's hold does not survive the
                    // move, and the countdown it replaced resumes.
                    endPausedHold(over: point)
                }
                decideChrome(at: point)
                updatePeek(at: point)
            case .ended:
                lastHoverPoint.value = nil
                // The pointer left the picture — almost always upward, into the
                // titlebar it has just summoned. That is the opposite of the
                // pointer going quiet, and fading the traffic lights out from
                // under a hand that is reaching for them is the one thing this
                // must not do. The bottom chrome is left to time out as usual:
                // a transport bar is not what the pointer went up there for.
                cursorIdle?.cancel()
                model.setPointerIdle(false)
                // Leaving the window is leaving the picture — a paused hold
                // has nobody left to stand for.
                endPausedHold(over: nil)
                // And the pointer itself is counted gone a hold from here,
                // whatever left: see `armExitCountdown`.
                armExitCountdown()
                // The pointer left the window entirely. Nothing it was holding
                // open should stay open — but with the same grace as anywhere
                // else, and never mid-drag: dragging the strip taller can carry
                // the pointer clean off the bottom of the window.
                edgeDwell?.cancel()
                if !isDraggingPeek, peek.inspector || peek.filmstrip {
                    releasePeek { peek = EdgePeek() }
                }
            }
        }
        .onChange(of: playback.isPlaying) { _, playing in
            // Playback *starting* puts the transport away. Playback stopping
            // must not bring it back: it stops on every navigation, a beat
            // before the next clip loads, which made switching clips flash the
            // controls.
            guard playing, chrome == .full else { return }
            idle?.cancel()
            chrome = .hidden
            pausedHold = false
        }
        // A tool taking the mouse takes the chrome with it, the moment it
        // arrives: pills that take clicks while somebody crops or paints are
        // taking clicks meant for the frame (see `ChromeWake`). Starting a
        // stroke is the same thing one layer down — the mask tool is already
        // engaged, but a chrome the stroke was not asked through should not
        // survive the stroke's first point. Ending either is allowed to stay
        // quiet: nothing has moved to re-summon by, and the next real hover
        // decides.
        .onChange(of: develop.overlayTool) { _, tool in
            // The hint's rule, one rule for every tool: it states itself on
            // the tool's arrival and leaves with it, and between the two it
            // is timed only — no stroke, drag or gesture retracts it, because
            // keystone and the eyedropper own no such flag and a hint that
            // behaved differently per tool would not be one rule. It is the
            // one chrome the engagement does not hide, because hiding chrome
            // is what the engagement *does*, and its keys are what gets the
            // hand back out.
            toolHintTask?.cancel()
            toolHintTask = nil
            guard tool != .none else {
                withAnimation(.easeOut(duration: ChromeTiming.quickFade)) { toolHint = nil }
                hideChromeNow()
                return
            }
            hideChromeNow()
            withAnimation(.easeOut(duration: ChromeTiming.quickFade)) { toolHint = tool }
            toolHintTask = Task {
                try? await Task.sleep(for: .seconds(ChromeTiming.toolHintHold))
                guard !Task.isCancelled else { return }
                withAnimation(.easeOut(duration: ChromeTiming.quickFade)) { toolHint = nil }
            }
        }
        .onChange(of: layerState.isDrawing) { _, drawing in
            cursorIdle?.cancel()
            model.setPointerIdle(false)
            guard drawing else { return }
            hideChromeNow()
        }
        .onChange(of: develop.cropGestureEngaged) { _, engaged in
            guard engaged else { return }
            cursorIdle?.cancel()
            model.setPointerIdle(false)
        }
        .focusable()
        .focusEffectDisabled()
        .focused($isFocused)
        .onAppear {
            navigatorViewport.viewer = model
            playback.activate()
            playback.setVolume(volume)
            focusViewer()
            bindKeyboard()
            // A pane's whole rect is SwiftUI's to hover; only the overlay has
            // a title band it cannot hear.
            if presentation == .fullWindow { installTitlebarMonitor() }
            // The pointer has not moved, so the hover has nothing to classify;
            // its location is read once and treated like a move. The viewer
            // often opens under a pointer already parked on the picture, and a
            // cursor over a photograph somebody is judging with the keys should
            // still go away.
            hideCursorIfOverPicture()
        }
        .onKeyPress(action: handle)
        // Pinned by any route — the menu's ⌘I goes straight to the model —
        // the pin takes the panel over from a peek. A peek left set under
        // it would hand the panel back on the next unpin wherever the
        // pointer was.
        .onChange(of: model.showsInspector) { _, pinned in
            if pinned { peek.inspector = false }
        }
        .onChange(of: model.currentID) { _, _ in
            // The popover is bound to the frame it was opened on. Arrowing away
            // with it up would leave it writing what you type into the picture
            // you just left; it commits and closes on the way out.
            showsNotePopover = false
            syncPlayback()
        }
        .onChange(of: model.isSettled) { _, _ in syncPlayback() }
        .onChange(of: model.itemsVersion) { _, _ in model.itemsChanged() }
        // Detection is async, so the correction can land a beat after the first
        // frame. When it does it is swapped onto the clip that is already
        // playing — never by reloading it, which would restart the network read
        // the user has been waiting on.
        .onChange(of: volume) { _, level in playback.setVolume(level) }
        .onChange(of: model.compositionToken) { _, _ in applyComposition() }
        // A volume mounting or leaving: a frame that could not be read asks
        // again, so the failure card goes as soon as the disk is back — for
        // a still through the model, for a clip by loading it afresh.
        .onChange(of: model.project.mountedVolumes) { _, _ in
            model.mountsChanged()
            if let item = model.current, playback.failedURL == item.url {
                model.forgetFailedClip()
                playback.stop()
                syncPlayback()
            }
        }
        // A rating write that failed reports only here; see the model.
        .onChange(of: model.project.failureMessage) { _, _ in model.libraryFailureChanged() }
        .onDisappear {
            unbindKeyboard()
            if let titlebarMonitor { NSEvent.removeMonitor(titlebarMonitor) }
            titlebarMonitor = nil
            cursorIdle?.cancel()
            model.setPointerIdle(false)
            NSCursor.setHiddenUntilMouseMoves(false)
            idle?.cancel()
            toolHintTask?.cancel()
            toolHint = nil
            edgeDwell?.cancel()
            peekRelease?.cancel()
            chrome = .hidden
            pausedHold = false
            peek = EdgePeek()
            // Only a viewer that closed takes its clip down. One that is
            // still open is moving — into Focus Mode, back into its pane —
            // or its tab was put away, which pauses it and lets the volume
            // go (`ViewerModel.suspendForHiddenTab`); either way the clip
            // goes on from where it is, under whichever view shows it next.
            if !model.isOpen {
                playback.stop()
                playback.invalidate()
            }
        }
    }

    /// Hands the window controller this viewer's `Esc` and focus, on its tab's
    /// `ViewerKeyboard`.
    private func bindKeyboard() {
        guard let keyboard = model.tab?.viewerKeyboard else { return }
        keyboard.bind(
            owner: mountID,
            escape: { escape() },
            reclaimFocus: {
                // The note card takes the keys itself once its note is read.
                guard !showsNotePopover else { return }
                focusViewer()
            }
        )
    }

    private func unbindKeyboard() {
        model.tab?.viewerKeyboard.unbind(owner: mountID)
    }

    /// SwiftUI's focus on the viewer — and, in a pane, the window's keys
    /// first: the grid under the picture keeps the first responder it had
    /// when the viewer opened over it, and every arrow would scroll it
    /// instead. Focus Mode's overlay is handed the keys by the window as it
    /// goes up. A pane that is not the focused one takes nothing.
    private func focusViewer() {
        if presentation == .pane {
            guard isActivePane else { return }
            windowModels.claimPaneKeyboard?()
        }
        isFocused = true
    }

    /// Edges the viewer extends past its safe area on: all of them over the
    /// window in Focus Mode; the top edge in a pane, where the viewer sits
    /// directly beneath its tab strip (or flush at `y = 0` when single-tab)
    /// while still respecting bottom window accessories and card bars.
    private var fullWindowEdges: Edge.Set {
        presentation == .fullWindow ? .all : .top
    }

    /// Focus Mode's floating panel, pinned or peeked. A pane has none: its
    /// panel is the window's inspector column.
    private var embedsInspector: Bool { presentation == .fullWindow }

    /// Below this a pinned left strip would leave the picture a sliver: it
    /// pins along the bottom instead (§3.5).
    private static let narrowPaneWidth: CGFloat = 480
    /// Below this even a bottom strip costs more than it shows: pinned reads
    /// as peek-only until the pane is wider again.
    private static let crampedPaneWidth: CGFloat = 360

    private var isNarrowPane: Bool {
        presentation == .pane && viewport.width > 0 && viewport.width < Self.narrowPaneWidth
    }

    /// The pin in effect: the stored one, except in a pane too cramped for
    /// any pinned strip. The stored preference is left as it is, so widening
    /// the pane brings the pinned strip back.
    private var stripPinned: Bool {
        filmstripPinned
            && !hidesFilmstripForLink
            && !(presentation == .pane && viewport.width > 0 && viewport.width < Self.crampedPaneWidth)
    }

    /// A full view linked to a grid pane has no filmstrip at all, pinned or
    /// peeked: the grid beside it is the navigation (the user's call,
    /// 2026-12-12). Focus Mode, where the grid is out of sight, keeps it.
    private var hidesFilmstripForLink: Bool {
        model.isLinked && presentation == .pane
    }

    /// The edge in effect: a pinned strip in a narrow pane runs along the
    /// bottom whatever the stored edge says.
    private var stripOnLeft: Bool {
        filmstripOnLeft && !(isNarrowPane && stripPinned)
    }

    /// A correction arriving after playback started. Falls back to a full load
    /// only when there is nothing playing for it to be applied to.
    private func applyComposition() {
        guard let item = model.current, item.kind == .video,
              playback.currentURL == item.url
        else {
            syncPlayback()
            return
        }
        if !playback.applyComposition(model.videoComposition) { syncPlayback() }
    }

    /// Takes the pointer away once it has been still for a moment.
    ///
    /// `setHiddenUntilMouseMoves` rather than the balanced `hide`/`unhide`
    /// pair, because it is the one API that gets the second half of this
    /// right: AppKit brings the cursor back on a real mouse movement and on
    /// nothing else. Arrowing through a hundred frames moves the picture, not
    /// the mouse, so the pointer stays gone — which is the whole point of
    /// hiding it over a photograph someone is judging. Nothing has to be
    /// balanced or restored either, so an unbalanced call cannot leave a
    /// cursorless Mac behind; `onDisappear` puts it back regardless.
    ///
    /// Only armed where `cursorIdleCounts` allows it: the same moves that do
    /// count toward hiding also disarm any clock still running over elsewhere.
    ///
    /// The arm-time point is kept and the gate re-tested at *firing*, not just
    /// at arming: the two seconds a hold runs are also the two seconds a tool
    /// needs to take the mouse (mount under a still, `c` into the crop before
    /// the clock fires), and a cursor that vanished into the middle of a grip
    /// it was already holding would take the tool's own feel with it. The
    /// tool's `onChange` cancels this clock as its first act; this re-test is
    /// what stands when the state moves without a change worth an `onChange`.
    /// Armed by the media view's own NSView activity, which carries no point:
    /// the pointer is stationary wherever it is, and the read below settles
    /// the same question the hover's own point would.
    private func hideCursorWhenIdle() {
        hideCursorWhenIdle(whileOver: currentMousePoint())
    }

    /// The arm site's point is kept and the gate re-tested at *firing*, not
    /// just at arming: the two seconds a hold runs are also the two seconds a
    /// tool needs to take the mouse (mount under a still, `c` into the crop
    /// before the clock fires), and a cursor that vanished into the middle of
    /// a grip it was already holding would take the tool's own feel with it.
    /// The tool's `onChange` cancels this clock as its first act; the re-test
    /// stands when the state moves without a change worth an `onChange`.
    private func hideCursorWhenIdle(whileOver point: CGPoint?) {
        cursorIdle?.cancel()
        model.setPointerIdle(false)
        cursorIdle = Task {
            try? await Task.sleep(for: .seconds(ChromeTiming.cursorHold))
            guard !Task.isCancelled else { return }
            guard let point, cursorIdleCounts(at: point) else { return }
            NSCursor.setHiddenUntilMouseMoves(true)
            model.setPointerIdle(true)
        }
    }

    /// Counts the pointer gone a hold after it left the content — the one
    /// way the row learns the window was left. `hideCursorWhenIdle` cannot
    /// serve: its firing re-tests the arm-time point, and a pointer that
    /// left the window has no point left to test, so that clock would
    /// return without ever counting it gone and the row would live on over
    /// a window nobody is touching. Deliberately *bare*, then — no point,
    /// no cursor work: there is nothing under the pointer here to hide a
    /// cursor for. The title band is the other destination a departing
    /// pointer has, and its monitor's first move cancels this clock again,
    /// so resting on the band keeps the row the way resting on any other
    /// work does.
    private func armExitCountdown() {
        cursorIdle?.cancel()
        cursorIdle = Task {
            try? await Task.sleep(for: .seconds(ChromeTiming.cursorHold))
            guard !Task.isCancelled else { return }
            model.setPointerIdle(true)
        }
    }

    /// Whether a pointer coming to rest *here* earns the hidden cursor: only
    /// over the picture itself, and never while an edit tool has the mouse —
    /// a cursor that vanished 2 s into a crop drag would take the handle
    /// sense of its own grip with it. This is also how the traffic lights go
    /// (`pointerIdle`), and a light that faded while the pointer rested on the
    /// strip it was reaching for would be chrome refusing a summons — so
    /// everywhere else the count is undone rather than armed, the same move
    /// re-arming nothing.
    private func cursorIdleCounts(at point: CGPoint) -> Bool {
        // In a pane, only the focused one: a cursor that vanished over a
        // sibling pane would be one the user was not looking at.
        guard presentation == .fullWindow || isActivePane else { return false }
        return chromeRegion(at: point) == .picture && !editingOwnsTheMouse
    }

    /// The pointer's location in this window's content coordinates, read
    /// fresh — the same `NSEvent.mouseLocation` read and window flip the
    /// title-band monitor turns its events with. `nil` when the pointer is
    /// not over this window's content at all, or the window is not the
    /// viewer's.
    private func currentMousePoint() -> CGPoint? {
        guard let window = windowBox.window, let content = window.contentView else { return nil }
        let inWindow = window.convertFromScreen(
            NSRect(origin: NSEvent.mouseLocation, size: .zero)).origin
        guard presentation == .fullWindow else {
            // A pane is somewhere inside the window: the probe on this
            // view's background has its frame, and turns the point into the
            // coordinates the hover reports.
            guard let probe = windowBox.view else { return nil }
            let local = probe.convert(inWindow, from: nil)
            guard probe.bounds.contains(local) else { return nil }
            return CGPoint(x: local.x, y: probe.isFlipped ? local.y : probe.bounds.height - local.y)
        }
        guard content.bounds.contains(inWindow) else { return nil }
        return CGPoint(x: inWindow.x, y: content.bounds.height - inWindow.y)
    }

    /// The idle clock started the same way a move would, from a location read
    /// once. The viewer often opens under a pointer that has not moved in a
    /// minute and will not move soon; without this its cursor over the
    /// photograph waited for a move that never came.
    private func hideCursorIfOverPicture() {
        guard let point = currentMousePoint(), cursorIdleCounts(at: point) else { return }
        hideCursorWhenIdle(whileOver: point)
    }

    /// The pointer moved *over the picture*, so for a clip the transport
    /// comes out — the only chrome left over the picture. Away again a beat
    /// later — but only while something is playing.
    ///
    /// Decided by `ChromeWake`, in the package: which region the pointer was
    /// over, and whether a tool is owning the mouse, are `decideChrome`'s
    /// inputs; this only applies what that policy allows. The one fact applied
    /// here directly is `holdsWhilePaused` — not a statement about a movement
    /// at all, but about what is on screen.
    private func revealFull() {
        idle?.cancel()
        chrome = .full
        // A paused clip keeps its controls; everything else — a playing clip,
        // and a still's RAW/JPG switch — goes away again once the pointer
        // stops moving.
        let holds = ChromeWake.holdsWhilePaused(
            isVideo: model.current?.kind == .video,
            isPlaying: playback.isPlaying,
            // Only picture moves reach this call — `decideChrome` would have
            // routed anything else to `mustHide` or nothing — so the hold's
            // region is settled before it is asked for.
            over: .picture
        )
        pausedHold = holds
        guard !holds else { return }
        idle = Task {
            try? await Task.sleep(for: .seconds(ChromeTiming.revealHold))
            guard !Task.isCancelled else { return }
            chrome = .hidden
            pausedHold = false
        }
    }

    /// Ends a paused clip's transport hold when its pointer stops working the
    /// picture. The hold is regional (see `ChromeWake.holdsWhilePaused`): it
    /// stands for the picture-region pointer that summoned the transport, and
    /// a move to the strip, the panel or the band — or the pointer leaving the
    /// window, or ending its hover — is the viewer there hearing the ordinary
    /// countdown resume, because the strip's moves are not the transport's
    /// business.
    ///
    /// A hold is a flag standing (see the state's doc), set only while the
    /// transport is up: whatever the pointer is over now, if a hold in fact
    /// stands and the pointer has stopped working the picture, the countdown
    /// it displaced resumes. Whether a still is video, playing or not is the
    /// policy's, in `ChromeWake.pausedCountdownArms` — the state is the
    /// viewer's ledger, the rule the package's.
    ///
    /// `point` is the move's own point where one exists; `nil` stands for the
    /// moves with no picture geometry of their own (the title band, the hover
    /// ending) and for geometry not yet measured, all of which are equally
    /// not-the-picture.
    private func endPausedHold(over point: CGPoint?) {
        let region = point.map(chromeRegion) ?? .outside
        guard ChromeWake.pausedCountdownArms(
            holdStanding: pausedHold,
            isVideo: model.current?.kind == .video,
            isPlaying: playback.isPlaying,
            over: region)
        else { return }
        pausedHold = false
        idle = Task {
            try? await Task.sleep(for: .seconds(ChromeTiming.revealHold))
            guard !Task.isCancelled else { return }
            chrome = .hidden
            pausedHold = false
        }
    }

    /// Movement over the title-bar band keeps the traffic lights lit and the
    /// pointer counted as present.
    ///
    /// The band belongs to the window's titlebar container (put back so the
    /// traffic lights exist: `LibraryWindowController.updateWindowButtons`),
    /// which sits above the
    /// SwiftUI content and takes the mouse events itself, so the continuous
    /// hover above never sees a pointer there and the lights stayed dead until
    /// the cursor rule came back down. A local monitor hears every mouse move
    /// in the app: this acts only on real moves, in this viewer's key window,
    /// inside the band (below it the hover already works), and returns the
    /// event untouched. The cursor is left alone there: it is on the window
    /// buttons.
    ///
    /// What it deliberately does not do is speak for the on-picture chrome:
    /// the plan's whole point is that only movement *over the picture* may
    /// wake it. The band's moves serve everything else the pointer's
    /// presence keeps on screen — the row, which reads the very
    /// `pointerIdle` this keeps false (`headerVisible`), and the peeks —
    /// and nothing more.
    private func installTitlebarMonitor() {
        guard titlebarMonitor == nil else { return }
        titlebarMonitor = NSEvent.addLocalMonitorForEvents(matching: .mouseMoved) { event in
            MainActor.assumeIsolated { handleTitlebarMove(event) }
            return event
        }
    }

    private func handleTitlebarMove(_ event: NSEvent) {
        // Only this viewer's own window — never another library window or a
        // settings/activity window.
        guard let window = event.window, window === windowBox.window,
              window.isKeyWindow, window.titleVisibility == .hidden,
              let content = window.contentView else { return }
        // Above the layout rect is the titlebar; below it the SwiftUI hover works.
        guard event.locationInWindow.y >= window.contentLayoutRect.maxY else { return }
        let point = CGPoint(x: event.locationInWindow.x, y: content.bounds.height - event.locationInWindow.y)
        // As in the hover: the first observation is a baseline, and a
        // stationary pointer re-announced is not movement.
        guard let last = lastHoverPoint.value else {
            lastHoverPoint.value = point
            return
        }
        if abs(point.x - last.x) < 1, abs(point.y - last.y) < 1 { return }
        lastHoverPoint.value = point
        cursorIdle?.cancel()
        model.setPointerIdle(false)
        // The band is not the picture either: it does not wake the chrome, and
        // it does not stand in for it on a paused clip's hold.
        endPausedHold(over: nil)
        updatePeek(at: point)
    }

    /// A tool that owns the mouse, as one fact: `ChromeWake` reads it as three
    /// input flags, and so does every gate in this file.
    private var editingOwnsTheMouse: Bool {
        develop.overlayTool != .none || layerState.isDrawing || develop.cropGestureEngaged
    }

    /// The wake rule, applied. Only movement over the picture may summon the
    /// on-picture chrome; anything a tool is owning must come down; a live
    /// resize summons nothing. The panels and the strip keep the edge peeks
    /// (`updatePeek`, as before) and the title band keeps the traffic lights —
    /// the chrome over the picture is no longer any of theirs.
    private func decideChrome(at point: CGPoint) {
        let decision = ChromeWake.decide(ChromeWakeInput(
            region: chromeRegion(at: point),
            toolEngaged: develop.overlayTool != .none,
            isPainting: layerState.isDrawing,
            isCropping: develop.cropGestureEngaged,
            isResizing: windowBox.window?.inLiveResize ?? false
        ))
        if decision.mustHide {
            hideChromeNow()
        } else if decision.mayWake {
            revealFull()
        }
    }

    /// Which part of the window the pointer is on, in the terms the policy
    /// reads. The title band is produced here from *geometry* — the hover
    /// never reports a pointer there, but points read from the window (the
    /// arm-time location behind `hideCursorWhenIdle()`) can land in it, and
    /// the band's work must classify honestly: a pointer resting on the
    /// traffic lights neither earns the hidden cursor nor stands in for the
    /// picture on a paused clip's hold. Unmeasured frame geometry answers
    /// `.outside`: until the viewport has been sized, nothing here is
    /// entitled to read as the picture (the same guard `updatePeek` stands
    /// behind).
    ///
    /// Measured with the same geometry `updatePeek` uses, deliberately: the
    /// region classification and the peek logic should answer identically or
    /// they will drift. The strip at *any* edge counts (`isOverFilmstrip`
    /// already reads wherever it sits), and the band outranks the strip and
    /// panel corners it sits over.
    private func chromeRegion(at point: CGPoint) -> ChromeWakeRegion {
        guard viewport.width > 0, viewport.height > 0 else { return .outside }
        if isOverTitleBand(point) { return .titleStrip }
        if isOverInspector(point) { return .inspector }
        if isOverFilmstrip(point) { return .filmstrip }
        return .picture
    }

    /// The title-bar band in this view's content coordinates: everything
    /// above the window's layout rect, with the exact measure the band
    /// monitor turns its events by. `nil` geometry — no window yet — is
    /// simply not the band.
    private func isOverTitleBand(_ point: CGPoint) -> Bool {
        // A pane sits below the toolbar: there is no band over it.
        guard presentation == .fullWindow,
              let window = windowBox.window, let content = window.contentView else { return false }
        return point.y < content.bounds.height - window.contentLayoutRect.maxY
    }

    /// Takes the on-picture chrome down at once, and stays down until
    /// something re-reveals it: a tool took the mouse.
    private func hideChromeNow() {
        idle?.cancel()
        chrome = .hidden
        pausedHold = false
    }

    /// The row's answer to a key. Rating, rendition and compare keys change
    /// what the strip states, and the strip is on screen only while the
    /// pointer is counted present — which a keypress, moving nothing, can
    /// leave untrue. This counts it present for the answer's sake and lets
    /// the ordinary idle clock take the row down again.
    ///
    /// Deliberately nothing more. No chrome over the picture is lifted by a
    /// key: `ChromeWake`'s doctrine is that movement wakes it, and the
    /// transport is the pointer's to summon — on a still or a clip. And a
    /// tool that owns the mouse keeps the stage it took: its key hint, not
    /// the row, is the chrome on screen.
    private func wakeHeaderRow() {
        guard !editingOwnsTheMouse else { return }
        // The gated arm re-tests its point at firing, which is what makes
        // this one call enough: a key pressed during a cull, with the
        // pointer parked over the picture, lets row and cursor fade together
        // on the usual clock; a key pressed while the pointer rests anywhere
        // else leaves it counted present, exactly as the lights behave for
        // a pointer resting on the work it is over.
        hideCursorWhenIdle()
    }

    /// The keys the engaged tool answers to — read off `handle`, never
    /// invented: keystone's Return *applies* (every other tool's just leaves),
    /// the mask's brush size has its own pair, and the two pick tools' whole
    /// operation is one click, so only the way out needs saying.
    private func toolKeys(for tool: OverlayTool) -> String {
        switch tool {
        case .none: return ""
        case .crop:
            return String(localized: "Return or Esc ends the crop")
        case .keystone:
            return String(localized: "Return applies · Esc cancels")
        case .whiteBalance:
            return String(localized: "Click sets the grey · Esc ends it")
        case .mask:
            // By what is being drawn: the brush has its size pair, a gradient
            // its nudge and modifier keys, an AI selection its two clicks.
            let layer = develop.layers.first { $0.id == develop.activeLayerID }
            switch layerState.component(in: layer)?.shape {
            case .linear, .radial:
                return String(localized: "Arrows nudge · ⇧ snaps · ⌘-drag redraws · Esc ends it")
            case .select:
                return String(localized: "Click adds · ⌥-click leaves out · Esc ends it")
            default:
                return String(localized: "[ smaller · ] bigger · Esc ends it")
            }
        case .pickRange:
            return String(localized: "Click picks a colour · Esc ends it")
        }
    }

    /// Takes the keyboard back for the viewer — unless the click that asked
    /// for it landed in a text field.
    ///
    /// The inspector's note editor is the one thing in this window that wants
    /// the keys more than the viewer does. Its `NSTextView` becomes first
    /// responder on mouse-*down*, so by the time a tap ends there is something
    /// to ask, and asking is the only way to tell: the editor's own
    /// `isEditingText` is still false at that instant, so a click into an empty
    /// note would be undone by the very gesture meant to keep Esc working.
    private func reclaimFocus() {
        guard !(NSApp.keyWindow?.firstResponder is NSTextView) else { return }
        focusViewer()
    }

    /// Puts the note away. `NotePopover` writes on its way out, so this is
    /// only about who has the keyboard afterwards.
    private func closeNote() {
        showsNotePopover = false
        focusViewer()
    }

    private func toggleMute() {
        isMuted.toggle()
        playback.setMuted(isMuted)
        focusViewer()
    }

    // MARK: - Layout

    /// The frame and everything that belongs to it. Sized by the `HStack`, so
    /// opening the panel makes this narrower rather than covering it.
    @ViewBuilder
    private func picture(for item: Asset) -> some View {
        ZStack {
            content(for: item)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .clipped()

            VStack {
                Spacer()
                // The transport — the only thing left of the old bottom stack.
                // Pair, log and rating have moved to the status strip,
                // stated in the title band's row beside its neighbours: an
                // occasional decision read
                // better there than as a pill that had to be summoned to be
                // answered.
                // Not for a clip the player refused: a play button that does
                // nothing is the thing the failure card replaces.
                if item.kind == .video, playback.hasItem, playback.failedURL == nil, !chromeIsInPanel {
                    VideoChrome(
                        playback: playback,
                        isMuted: isMuted,
                        volume: $volume,
                        isExpanded: chrome == .full,
                        onMute: toggleMute,
                        refocus: { focusViewer() }
                    )
                    // The transport's two homes hand over asymmetrically, like
                    // the strip: leaving is instantaneous, arriving fades. Two
                    // copies of the same transport for a fade's length read as
                    // a glitch, not as a move.
                    .transition(.asymmetric(insertion: .opacity, removal: .identity))
                }
            }
            // The transport fades as one piece — play, timecodes, scrubber,
            // volume together — never caught half in and half out of the frame.
            .opacity(chrome.isVisible ? 1 : 0)
            // No slide, and barely a fade: "hide on play" has to read as gone
            // the moment the frame starts moving.
            .animation(.easeOut(duration: ChromeTiming.quickFade), value: chrome.isVisible)
            .allowsHitTesting(chrome.isVisible)
            // The pills are a material, and a material follows the *system*
            // appearance rather than what is behind it — which over the light
            // greys is a light pill on a light surround with white text in it.
            // The surround decides, not the system.
            .environment(\.colorScheme, background.isLight ? .light : .dark)

            // A tool's keys, stated once where the tool was taken — the one
            // chrome a tool's engagement does not hide (`toolHint`'s doc). It
            // is a sibling of the chrome, not a member, precisely because that
            // chrome's opacity is `Chrome` and the hint outlives it.
            if let toolHint {
                VStack {
                    Spacer()
                    Text(toolKeys(for: toolHint))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 12)
                        .padding(.vertical, 6)
                        .glassPill()
                        .padding(.bottom, 20)
                }
                // The surround decides light over dark, like every other pill.
                .environment(\.colorScheme, background.isLight ? .light : .dark)
                // Stated, not placed: a pill that takes a click mid-crop is
                // taking a click meant for the frame. Its stay is timed, so
                // there is nothing to click in the first place.
                .allowsHitTesting(false)
                .transition(.opacity)
            }

            // Over the picture rather than beside it: the whole point of `t` is
            // that a passing thought does not cost you the sidebar and the
            // third of the frame it covers.
            if showsNotePopover, let fileID = model.currentID {
                ZStack {
                    // Anywhere else commits and closes, the way clicking out of
                    // any other editor in this app does. It covers the picture
                    // only while the card is up, so the click that dismisses
                    // cannot also toggle playback underneath.
                    Color.clear
                        .contentShape(Rectangle())
                        .onTapGesture { closeNote() }

                    VStack {
                        Spacer(minLength: 0)
                        NotePopover(model: model.project, assetID: fileID, close: closeNote)
                            .padding(.bottom, 96)
                    }
                }
                .environment(\.colorScheme, background.isLight ? .light : .dark)
                .motionTransition(.opacity.combined(with: .scale(scale: 0.97)))
            }
        }
    }

    /// Opening and closing the peeked panels, from where the pointer is.
    ///
    /// A dwell rather than accumulated travel, because at the edge of a screen
    /// there is no travel left to accumulate: the pointer is clamped and stops
    /// reporting movement exactly when the user is pushing hardest. Leaning on
    /// the edge for a moment is the same gesture and the only one that can be
    /// measured from both a windowed and a full-screen edge.
    ///
    /// Closing is generous on purpose. The band that opens a panel is a few
    /// points wide; the region that *keeps* it open is the panel itself, so
    /// reaching into what you just summoned cannot dismiss it on the way.
    private func updatePeek(at point: CGPoint) {
        guard viewport.width > 0, viewport.height > 0 else { return }

        // A crop handle under the pointer, or a crop drag, keeps both bands
        // shut: reaching for a handle near an edge is not leaning on the edge,
        // and a strip rising under it takes the handle away mid-gesture.
        let cropBusy = develop.cropGestureEngaged
        let wantsInspector = embedsInspector
            && !model.showsInspector
            && !cropBusy
            && !isOverFilmstrip(point)
            && point.x >= viewport.width - Self.edgeBand
        // Leaning at the strip's own edge, whichever it is: the bottom from
        // below, the left from the left. The bands are the same width; only
        // the axis differs.
        let wantsFilmstrip = !stripPinned
            && !hidesFilmstripForLink
            && !cropBusy
            && !isOverInspector(point)
            && (stripOnLeft
                ? point.x <= Self.edgeBand
                : point.y >= viewport.height - Self.edgeBand)

        // Still inside what is already open: leave it alone. The column and the
        // strip are measured whole, which also covers the buttons floating over
        // the corner of one — reaching for the pin is not leaving. The
        // inspector's handle is the one button that lives *beside* its panel
        // rather than over it, so it says so itself via `overInspectorHandle`.
        let insideInspector = peek.inspector
            && (point.x >= viewport.width - Self.inspectorWidth || overInspectorHandle)
        let insideFilmstrip = peek.filmstrip
            && (stripOnLeft
                ? point.x <= filmstripWidth
                : point.y >= viewport.height - filmstripHeight)

        // Closing gets a grace, and a drag suspends it outright. Dragging the
        // strip's top edge upward takes the pointer *out* of the strip by
        // definition, and a peek that closed on that would take the grip with
        // it — which is the one thing a resize must not do.
        if insideInspector || insideFilmstrip || isDraggingPeek {
            holdPeek()
        } else {
            if peek.inspector, !wantsInspector { releasePeek { peek.inspector = false } }
            if peek.filmstrip, !wantsFilmstrip { releasePeek { peek.filmstrip = false } }
        }

        guard (wantsInspector && !peek.inspector) || (wantsFilmstrip && !peek.filmstrip)
        else {
            edgeDwell?.cancel()
            return
        }
        // Re-armed rather than restarted: leaning along the bottom edge should
        // not keep resetting the count.
        guard edgeDwell == nil || edgeDwell?.isCancelled == true else { return }
        edgeDwell = Task {
            try? await Task.sleep(for: .seconds(ChromeTiming.peekDwell))
            guard !Task.isCancelled else { return }
            // Asked again, against where the pointer is *now* rather than where
            // it was when this was armed. A pointer that crossed the band on
            // its way somewhere else and stopped would otherwise have the panel
            // open under it a moment later — with the pointer now stationary,
            // no further hover arrives to close it, and it reads as a panel
            // that stuck by itself.
            guard let now = lastHoverPoint.value, !develop.cropGestureEngaged else {
                edgeDwell = nil
                return
            }
            if embedsInspector, !model.showsInspector, !isOverFilmstrip(now),
               now.x >= viewport.width - Self.edgeBand {
                peek.inspector = true
            }
            if !stripPinned, !isOverInspector(now),
               (stripOnLeft ? now.x <= Self.edgeBand
                                : now.y >= viewport.height - Self.edgeBand) {
                peek.filmstrip = true
            }
            edgeDwell = nil
        }
    }

    /// Whether the pointer is inside a panel that is already on screen.
    ///
    /// The two edge bands cross in the bottom-right corner, and whichever panel
    /// is *already* up owns that corner. Running the pointer along the strip to
    /// reach the pin at its right end would otherwise summon the sidebar on the
    /// way — a gesture aimed at one control opening a different one.
    ///
    /// Only counts a panel that is showing. With both away the corner belongs
    /// to neither, and leaning into it is as good a request for one as the
    /// other.
    private func isOverFilmstrip(_ point: CGPoint) -> Bool {
        guard peek.filmstrip || stripPinned else { return false }
        return stripOnLeft
            ? point.x <= filmstripWidth
            : point.y >= viewport.height - filmstripHeight
    }

    private func isOverInspector(_ point: CGPoint) -> Bool {
        embedsInspector
            && (peek.inspector || model.showsInspector)
            && (point.x >= viewport.width - Self.inspectorWidth || overInspectorHandle)
    }

    /// Pinning and unpinning the panel: the handle's click and the `I` key.
    ///
    /// From a peek this pins, because `showsInspector` is false while
    /// peeking — a peek is not the panel being open, it is the panel being
    /// *held* open. Pinning takes the panel over from the peek; the panel
    /// stays where it is and the picture makes room beside it.
    ///
    /// Unpinning with the pointer inside the panel, or on its handle, hands
    /// the panel back to the peek instead of closing it: the pointer is
    /// holding it, exactly as it would hold a peek it had summoned, and the
    /// panel leaves when the pointer does. Closing it outright put the
    /// pointer back on the edge it was unpinned from, and the edge dwell
    /// summoned it again a moment later — the panel left and came back under
    /// a click that only meant "stop taking the picture's width".
    private func toggleInspectorPin() {
        // In a pane there is no pin and no peek: `I` is the window's
        // inspector column, as it is over the grid.
        guard embedsInspector else {
            model.showsInspector.toggle()
            return
        }
        if model.showsInspector {
            let pointerHolds = overInspectorHandle
                || lastHoverPoint.value.map(isOverInspector) == true
            model.showsInspector = false
            peek.inspector = pointerHolds
        } else {
            model.showsInspector = true
            peek.inspector = false
        }
    }

    /// The pointer is on something that should keep a peeked panel open.
    private func holdPeek() {
        peekRelease?.cancel()
        peekRelease = nil
    }

    /// The pointer left one of those things. Closing is deferred by a breath,
    /// so that crossing *between* them — the panel and the buttons over it —
    /// reads as staying rather than as two separate departures.
    private func releasePeek(_ close: @escaping () -> Void) {
        guard !isDraggingPeek else { return }
        peekRelease?.cancel()
        peekRelease = Task {
            try? await Task.sleep(for: .seconds(ChromeTiming.peekGrace))
            guard !Task.isCancelled else { return }
            close()
            peekRelease = nil
        }
    }

    /// How close to the edge counts as leaning on it, and for how long.
    ///
    /// Wide, deliberately. Full screen clamps the pointer against the edge for
    /// you, so a few points is plenty there; in a window there is nothing to
    /// stop against and a narrow band has to be *aimed at*, which is not what
    /// leaning on an edge should feel like. The dwell is what keeps this from
    /// firing on the way past, so the band can afford to be generous. At 24 it
    /// still had to be hunted for — 44 makes brushing the frame's edge enough.
    private static let edgeBand: CGFloat = 44

    /// The title strip's height at its top-left, where the traffic lights sit:
    /// how far down the *tiles* of a left-column strip start, while the
    /// material behind them runs the full height. A strip along the bottom
    /// needs none — nothing of the band is over it.
    private static let titleStripClearance: CGFloat = 28

    private var filmstrip: some View {
        FilmstripBar(
            model: model,
            isPinned: stripPinned,
            togglePin: {
                // From the pin in effect: below the cramped width the strip
                // only peeks, and the pin there keeps it pinned for later.
                filmstripPinned = !stripPinned
                // Pinning takes over from the peek that summoned it; leaving it
                // set would hold a second copy open under the pinned one.
                peek.filmstrip = false
            },
            edge: stripOnLeft ? .left : .bottom,
            toggleEdge: {
                filmstripOnLeft = !stripOnLeft
                // The pointer was leaning on the old edge; at the new one it is
                // no longer inside the strip, so the peek has no reason left.
                // The next lean summons it again, at the edge it moved to.
                peek.filmstrip = false
            },
            // At the left, the scroll run starts below the title strip while
            // the material fills the corner under it; at the bottom there is
            // no corner to clear. In a pane with no tab bar and a collapsed
            // sidebar, the traffic lights and sidebar chrome occupy that same
            // top-left band.
            topInset: stripOnLeft && (presentation == .fullWindow || leadingCornerInset > 0)
                ? Self.titleStripClearance
                : 0,
            refocus: { focusViewer() },
            // Each home carries its own stored size: height at the bottom,
            // width at the left, both remembered, neither one's drag
            // overwriting the other's.
            size: stripOnLeft ? $filmstripWidth : $filmstripHeight,
            onResizing: { dragging in
                isDraggingPeek = dragging
                if dragging { holdPeek() }
            }
        )
        .environment(\.colorScheme, background.isLight ? .light : .dark)
    }

    /// The metadata panel, as a column beside the picture.
    private func inspector(for item: Asset) -> some View {
        InspectorPanel(
            model: model.project,
            item: item,
            selectionCount: 1,
            // The row rides the corner pair's band: `1` from the top — matching
            // `inspectorToggle` and `WindowChromeController`'s 14.5-pt traffic-light
            // centre line — so the 28-tall row stays on the same centre line as
            // the corner pair (InspectorPanel holds `FootHousing.cornerPairWidth`).
            topPadding: 1,
            onInteraction: reclaimFocus,
            header: {
                // The strip's panel home, as this panel's header row: while
                // the panel is open this row is where the same facts are
                // stated, so none of them can be up over the picture at the
                // same time (the title home's gate is `panelIsOpen`).
                StatusStrip(model: model, refocus: { focusViewer() }, home: .panel)
            },
            footer: {
                // The compact transport in its own capsule, eight points
                // above the mode switch — for a clip. Always on while the
                // panel is open: a transport you must re-summon by closing
                // the panel you just opened to read the metadata would be no
                // way to work a take. Stills leave the one pill.
                ViewerPanelTransport(model: model, refocus: { focusViewer() })
            }
        )
        .frame(width: Self.inspectorWidth)
        // Thick, unlike the viewer's other chrome. The pills are small and
        // float over a corner; this is a full-height column, and a thin
        // material let a bright frame's colour through the whole panel — hard
        // to read, and a green cast across the one part of the window that is
        // supposed to be neutral while somebody judges a grade.
        .background(.thickMaterial)
        .overlay(alignment: .leading) { Divider() }
        // A click anywhere in the panel hands the keys back, the way every
        // other control in the viewer does. Without it, copying one value
        // leaves the arrows and Esc dead. Simultaneous rather than exclusive,
        // so the buttons and text selection inside still work; a selection
        // *drag* is not a tap and survives.
        .simultaneousGesture(TapGesture().onEnded { reclaimFocus() })
    }

    /// Whether the panel is open in either of its forms — pinned, or held
    /// open by the pointer. The chrome's two homes turn on it: the strip and
    /// the transport move into the panel's pill while it is open, and the
    /// same facts must never be visible in both homes at once.
    private var panelIsOpen: Bool {
        embedsInspector && (model.showsInspector || peek.inspector)
    }

    /// The window's inspector column carries this viewer's status strip and
    /// clip transport: a pane viewer in the focused pane, with the column
    /// open (`InspectorPaneRoot`). The strip has one home at a time, so the
    /// pane's own goes then.
    private var outerPanelCarriesChrome: Bool {
        presentation == .pane && isActivePane && model.showsInspector
    }

    /// The strip and the transport live in a panel, this viewer's own or the
    /// window's — not over the picture.
    private var chromeIsInPanel: Bool {
        panelIsOpen || outerPanelCarriesChrome
    }

    /// Whether the title band's whole row is on screen — and it is the
    /// traffic lights' own rule, read straight off the same flag the window
    /// controller's traffic-light fade reads for its `pointerIdle` tracking,
    /// so the row (lights, corner buttons,
    /// strip) appears and leaves together by construction rather than by any
    /// synchronised second state. A move anywhere counts the pointer
    /// present; resting over the picture counts it gone again
    /// (`cursorIdleCounts`); the band monitor counts its moves
    /// (`handleTitlebarMove`); a key that changed what the strip states
    /// counts it present for the answer's sake (`wakeHeaderRow`); and a
    /// pointer that leaves the window is counted gone a hold later
    /// (`armExitCountdown`). Only the on-picture chrome is not this: the
    /// transport wakes from the picture alone, by `ChromeWake`'s rule.
    private var headerVisible: Bool {
        !model.pointerIdle
    }

    /// Whether the status strip's title-bar home is the one on duty: the
    /// panel's open state owns the strip — while the panel is open, pinned or
    /// peeked, the strip and the transport live in the panel's header, so the
    /// same facts are never stated in both homes at once.
    private var showsStatusStrip: Bool {
        !chromeIsInPanel
    }

    /// Whether the corner pair — the close button and the panel's handle — is
    /// on screen, one rule for both because they rise or fade together: with
    /// the panel open, pinned or peeked, the pair sits on the panel and is part
    /// of its furniture, there without anyone waving at the screen (the user's
    /// call, 2026-10-14, originally for the toggle; the close button joins it).
    /// With the panel closed the pair is part of the row instead, and
    /// `headerVisible` says so.
    private var showsToggle: Bool {
        panelIsOpen || headerVisible
    }

    /// The strip's title-bar home: aligned `.top` on the picture column, so
    /// it is centred on what it describes. The top padding is the corner
    /// buttons' own — both capsules 28 tall, tops 12 down, one centre line
    /// through lights, buttons and strip — and `headerVisible` says whether
    /// the row is up at all. The strip stays mounted while its row is down,
    /// so a rating key that lands on a hidden row finds the strip there to
    /// state the answer when the same key counts the pointer back present.
    @ViewBuilder
    private var statusStrip: some View {
        if showsStatusStrip {
            StatusStrip(model: model, refocus: { focusViewer() }, home: .titleBand)
                // In a pane there is no traffic-light line to share unless
                // flush at the window's top edge with window chrome; in full
                // window the 28-tall capsule sits at `1` to share the 14.5-pt
                // traffic-light centre line with `inspectorToggle`.
                .padding(.top, presentation == .pane
                    ? (leadingCornerInset > 0 || trailingCornerInset > 0 ? 1 : 10)
                    : 1)
                // The surround decides light over dark, like every other pill —
                // the same edit as the viewer pill's own two homes.
                .environment(\.colorScheme, background.isLight ? .light : .dark)
                // The two homes hand over asymmetrically: the outgoing one
                // goes at once — the panel header is already fading in in its
                // place, and two copies of "RAW ★" for a fade's length read as
                // a glitch, not as a move — while the incoming one is allowed
                // its fade.
                .transition(.asymmetric(insertion: .opacity, removal: .identity))
                // Then the row's rule, after the panel's: hidden but still
                // mounted while the row is down, and taking no clicks — a
                // control that is invisible but hittable is a click trap over
                // the picture.
                .opacity(headerVisible ? 1 : 0)
                .animation(.easeOut(duration: ChromeTiming.quickFade), value: headerVisible)
                .allowsHitTesting(headerVisible)
        }
    }

    /// The panel's own handle. In the grid this lives in the toolbar; the
    /// viewer hides the toolbar, which left the only way to the inspector being
    /// a bare `I` that nothing on screen mentions.
    ///
    /// Fixed in the window's top-right corner — measured, not guessed:
    /// centre 29 points in from the right edge, 26 down — and it stays there
    /// with the panel open, over the panel's material. The 2026-10-11 shift
    /// that moved the pair out of the panel's way is reversed (the user's
    /// call, 2026-10-14): the panel's header row now starts *below* the pair
    /// rather than beside it, and a button that keeps its place never slides
    /// a sidebar control across the picture.
    /// The chain button, top-left over the picture: links this full view to
    /// the grid pane beside it, or lets go. Unlinked, it rises and fades with
    /// the corner buttons; linked, it stays. With more than one grid to link
    /// to, its menu (right-click) picks one.
    @ViewBuilder
    private var linkControl: some View {
        if let link, presentation == .pane {
            LinkChainButton(control: link)
                .contextMenu {
                    if link.grids.count > 1 {
                        ForEach(link.grids, id: \.id) { grid in
                            Button {
                                link.linkTo(grid.id)
                                focusViewer()
                            } label: {
                                if grid.id == link.linkedGridID {
                                    Label(grid.title, systemImage: "checkmark")
                                } else {
                                    Text(verbatim: grid.title)
                                }
                            }
                        }
                    }
                    if link.isLinked {
                        Divider()
                        Button("Unlink from Grid") {
                            link.toggle()
                            focusViewer()
                        }
                    }
                }
                .simultaneousGesture(TapGesture().onEnded { focusViewer() })
                .padding(.top, leadingCornerInset > 0 ? 1 : 10)
                .padding(.leading, 10 + leadingCornerInset)
                // Linked, it stays: with one tab per pane the strips that
                // would carry the chain are hidden, and this is then the
                // only sign that a click in the grid lands here.
                .opacity(headerVisible || link.isLinked ? 1 : 0)
                .animation(.easeOut(duration: ChromeTiming.quickFade), value: headerVisible)
                .allowsHitTesting(headerVisible || link.isLinked)
                .environment(\.colorScheme, background.isLight ? .light : .dark)
        }
    }

    @ViewBuilder
    private var cornerControls: some View {
        switch presentation {
        case .fullWindow: inspectorToggle
        case .pane: paneCornerControls
        }
    }

    /// A pane's corner: up into Focus Mode, and back to the grid. No
    /// inspector handle — the window's toolbar has the inspector toggle, and
    /// the column it toggles is beside the pane. They rise and fade with the
    /// pane's strip, on the same pointer.
    private var paneCornerControls: some View {
        GlassEffectContainer(spacing: 0) {
            HStack(spacing: 8) {
                if let onNewTab {
                    ChromeButton(
                        systemImage: "plus",
                        help: String(localized: "New Tab (⌥-click to duplicate) — ⌘T")
                    ) {
                        onNewTab(NSEvent.modifierFlags.contains(.option))
                    }
                }
                if let onToggleFocusMode {
                    ChromeButton(
                        systemImage: "arrow.up.left.and.arrow.down.right",
                        help: String(localized: "Full-Window Focus — ⇧F")
                    ) {
                        onToggleFocusMode()
                    }
                }
                ChromeButton(
                    systemImage: "xmark",
                    help: String(localized: "Back to Grid — Esc")
                ) {
                    playback.stop()
                    model.close()
                }
            }
        }
        .padding(.top, trailingCornerInset > 0 ? 1 : 10)
        .padding(.trailing, 10 + trailingCornerInset)
        .opacity(headerVisible ? 1 : 0)
        .animation(.easeOut(duration: ChromeTiming.quickFade), value: headerVisible)
        .allowsHitTesting(headerVisible)
        .environment(\.colorScheme, background.isLight ? .light : .dark)
    }

    private var inspectorToggle: some View {
        // One container for the pair: two glass capsules 8 apart render as
        // separate glass that cannot sample each other, and Apple's guidance
        // is to group nearby glass in a container — it is also the
        // precondition for morphing between them later. The spacing is the
        // blend distance, not layout, so it is 0: the capsules stay two
        // capsules with their 8-point gap and all their geometry untouched,
        // and only share the container's one sampling pass. With the panel
        // open the pair's glass is off (`hasGlass: false`), and identity glass
        // in a container draws nothing — the pair sits bare on the panel as
        // before.
        GlassEffectContainer(spacing: 0) {
            HStack(spacing: 8) {
                // Leaving is the other thing you do from here, and `Esc` was the
                // only thing that said so — a key with nothing on screen behind it.
                // In Focus Mode the same glyph means what `Esc` does last:
                // back into the pane, the photo still open there.
                ChromeButton(
                    systemImage: "arrow.down.right.and.arrow.up.left",
                    help: onToggleFocusMode == nil
                        ? String(localized: "Close Full View — Esc")
                        : String(localized: "Exit Full-Window Focus — Esc"),
                    // The panel's own button while it is open — bare on its
                    // material, like the toggle beside it — glassed only while it
                    // floats over the photograph. A glass capsule that answered
                    // for the surround rendered as a dark blob on the light panel
                    // (user's screenshot, 2026-10-14).
                    hasGlass: !panelIsOpen
                ) {
                    if let onToggleFocusMode {
                        onToggleFocusMode()
                    } else {
                        playback.stop()
                        model.close()
                    }
                }
                // No visibility rule of its own: the pair is gated together by
                // `showsToggle` on the stack below. It used to fade with the
                // pointer alone (`headerVisible`) even with the panel open, which
                // hid one of the panel's own corner controls while the other and
                // the panel itself stayed — corner buttons that belong to the same
                // furniture rise and fall together.

                InspectorToggle(isPinned: model.showsInspector, isOpen: panelIsOpen) {
                    toggleInspectorPin()
                    focusViewer()
                }
            }
        }
        // Match `WindowChromeController.inspectorToggleButton` exactly:
        // the 28-tall capsule at `top: 1` centres at 15 pt (the 14.5-pt
        // traffic-light line), and the 32-wide capsule at `trailing: 6`
        // centres at `width - 22` — identical to the grid's 28-wide button at
        // `edgePadding: 8`.
        .padding(.top, 1)
        .padding(.trailing, 6)
        .opacity(showsToggle ? 1 : 0)
        .animation(.easeOut(duration: ChromeTiming.quickFade), value: showsToggle)
        .allowsHitTesting(showsToggle)
        // Hover says "the pointer is on the pin", which the hold-zone geometry
        // cannot see — the handle lives beside the panel, not over it. The
        // hold is taken the moment the pointer arrives: if the pointer then
        // stops over the button, no further move arrives to cancel a release
        // armed on the way in, and the panel would close under the click that
        // pins it.
        .onHover { over in
            overInspectorHandle = over
            if over, peek.inspector { holdPeek() }
        }
        .modifier(SurroundScheme(isActive: panelIsOpen, isLight: background.isLight))
    }

    // MARK: - Content

    @ViewBuilder
    private func content(for item: Asset) -> some View {
        // The develop document when there is one: authoritative, so the
        // viewer sizes to it as-is — a crop or split compare reshapes it and
        // the preview underneath cannot outvote it. Metadata otherwise.
        let documentSize = develop.documentSize
        ZStack {
            // One surface for both. The still (or the clip's poster frame) is
            // always underneath, so there is never a blank frame — including in
            // the moment before a clip's first video frame is ready — and the
            // video layer sits directly on top of it inside the same zoomable
            // document, so the two can never drift apart under a transform.
            //
            // The player layer is mounted for as long as the item is a clip,
            // deliberately *not* gated on the player having loaded this
            // particular URL: that gate churned the whole `NSView` on every
            // navigation and raced two `AVPlayerLayer`s on one `AVPlayer`,
            // which showed as the next clip overlapping the last.
            ZoomableMediaView(
                image: model.image?.image,
                player: playback.player,
                showsVideo: item.kind == .video,
                naturalSize: documentSize ?? naturalSize(of: item),
                naturalSizeIsAuthoritative: documentSize != nil,
                zoom: model.zoom,
                zoomToken: model.zoomToken,
                itemToken: model.currentID?.hashValue ?? 0,
                onToggleZoom: model.toggleZoom,
                onClick: clickedPicture,
                onMagnifiedChanged: model.setMagnified,
                onPointerActivity: hideCursorWhenIdle,
                onStep: model.step,
                develop: develop.canvas,
                overlayModel: develop,
                viewport: navigatorViewport,
                layerState: layerState,
                hidesPreviewForCompare: develop.compareMode != .off
            )
            // The picture, to VoiceOver: one image element named for the
            // file — never the scroll view and the drawn overlays inside it
            // (crop frame, keystone guides, gradient and mask handles, the
            // compare divider), which only the pointer and the keys operate.
            // While a tool is engaged its keys are the hint, the same words
            // the on-picture hint shows.
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(Text(verbatim: item.filename))
            .accessibilityAddTraits(.isImage)
            .accessibilityHint(Text(verbatim: toolKeys(for: develop.overlayTool)))

            // The spinner promises a picture on its way, so only while one
            // is: a file known gone or known unreadable has nothing coming,
            // and a spinner over it would wait forever.
            let failure = loadFailure(for: item)
            if model.image == nil, failure == nil, !item.isMissing {
                ProgressView().controlSize(.large)
            }

            if item.isMissing {
                UnavailableOverlay(
                    title: Text("This file is missing"),
                    detail: Text("It was in this folder the last time we looked. What you see is the cached preview.")
                )
                // The surround decides light over dark, as for the pills: a
                // material that ignored what is behind it is a light card on
                // a light frame, unreadable.
                .environment(\.colorScheme, background.isLight ? .light : .dark)
            } else if let failure {
                // Stated, not modal: the arrows, Esc and every other key go
                // on working, and a later read that lands — the volume back,
                // or the next frame — takes it away (`ViewerModel.loadFailure`,
                // `VideoPlaybackController.failedURL`).
                UnavailableOverlay(
                    title: failure == .offline
                        ? Text("This file’s disk is offline")
                        : Text("This file can’t be read"),
                    detail: failure == .offline
                        ? Text("Connect the disk or network share it is on, and it will load.")
                        : Text("It may be damaged, in a format this Mac can’t open, or on a share that stopped answering."),
                    note: model.image == nil ? nil : Text("What you see is the cached preview.")
                )
                .environment(\.colorScheme, background.isLight ? .light : .dark)
                // A statement over the picture, not a control: clicks and
                // double-clicks still reach the frame beneath.
                .allowsHitTesting(false)
            } else if item.kind == .video, !MediaClassifier.isLikelyPlayable(item.url) {
                UnavailableOverlay(
                    title: Text("Preview not available"),
                    detail: Text("This codec cannot be played here. The poster frame is shown instead.")
                )
                .environment(\.colorScheme, background.isLight ? .light : .dark)
            }
        }
    }

    /// Why this frame has nothing (better) to show, if a read has said so.
    /// A still asks the model, whose loupe read decides; a clip asks the
    /// player, and only about its own URL — a verdict on the last clip is
    /// not one on this.
    private func loadFailure(for item: Asset) -> ViewerModel.LoadFailure? {
        guard item.kind == .video else { return model.loadFailure }
        return playback.failedURL == item.url ? model.failureKind(for: item) : nil
    }

    /// What "100%" is a percentage of. Metadata where Pass B has read it, the
    /// decoded preview otherwise — and the preview is a thumbnail, so trusting
    /// it would make 100% mean 100% of a downscale.
    ///
    /// **Orientation is applied here.** Pass B stores the *sensor's* pixel
    /// dimensions alongside the EXIF orientation, so a portrait frame off a
    /// landscape sensor is recorded 6000×4000 with orientation 8 — the picture
    /// is 4000×6000 and the metadata says the opposite. Handing the unrotated
    /// pair to the viewer gave the document a landscape shape and stretched
    /// every quarter-turned frame across it.
    private func naturalSize(of item: Asset) -> CGSize? {
        guard let width = item.pixelWidth, let height = item.pixelHeight,
              width > 0, height > 0
        else { return nil }
        // 5–8 are the quarter turns (90° either way, with and without a
        // mirror); 1–4 leave the axes as they are.
        let quarterTurn = (5...8).contains(item.orientation ?? 1)
        return quarterTurn
            ? CGSize(width: height, height: width)
            : CGSize(width: width, height: height)
    }

    // MARK: - Playback

    /// Nothing starts until navigation settles. Holding `→` through twenty clips
    /// with sound on would otherwise fire twenty overlapping audio starts, and
    /// each one pays for a network read the user has already moved past.
    private func syncPlayback() {
        guard let item = model.current, item.kind == .video, !item.isMissing,
              MediaClassifier.isLikelyPlayable(item.url)
        else {
            playback.stop()
            return
        }

        guard model.isSettled else {
            // Arrowing away stops audio *before* the next item appears.
            playback.stop()
            return
        }

        playback.load(
            model.asset(for: item), muted: isMuted, composition: model.videoComposition
        )
        playback.setVolume(volume)
        playback.play(muted: isMuted)
    }

    /// A click on the picture itself. Only a clip has anything to do with it;
    /// the controls are SwiftUI views above this one and take their own
    /// clicks before it ever sees them.
    private func clickedPicture() {
        // In a pane the sidebar or the inspector may have the keys; the
        // picture is an AppKit view that takes no first responder of its own,
        // so the click says where they go.
        if presentation == .pane { focusViewer() }
        guard model.current?.kind == .video, playback.hasItem else { return }
        playback.togglePlayback(muted: isMuted)
    }

    // MARK: - Keys

    /// Arrow keys move the gradient on the picture while one is being
    /// edited there. Only plain and Shift: Command skims the clip and Option
    /// jumps a day, as below.
    private func nudgeGradient(_ press: KeyPress) -> Bool {
        guard develop.overlayTool == .mask, !develop.isVideo,
              press.modifiers.isDisjoint(with: [.command, .option, .control]),
              let layer = develop.layers.first(where: { $0.id == develop.activeLayerID }),
              let component = layerState.component(in: layer) else { return false }
        switch component.shape {
        case .linear, .radial: break
        default: return false
        }
        let step = press.modifiers.contains(.shift) ? 10 : 1
        let (dx, dy): (Int, Int)
        switch press.key {
        case .leftArrow: (dx, dy) = (-step, 0)
        case .rightArrow: (dx, dy) = (step, 0)
        case .upArrow: (dx, dy) = (0, -step)     // output space: y runs down
        case .downArrow: (dx, dy) = (0, step)
        default: return false
        }
        develop.nudgeMaskShape(layerID: layer.id, componentID: component.id, dx: dx, dy: dy)
        return true
    }

    /// A field editor (any text field's, a slider's value, a rename, a tag
    /// input) has the keyboard. Belt and braces alongside `isEditingText`: no
    /// bare-letter viewer shortcut may fire while any text field is active.
    private static var textHasKeyboard: Bool {
        NSApp.keyWindow?.firstResponder is NSText
    }

    /// The bindings some layouts can only type with ⌥ (see the chord guard
    /// in `handle`).
    private static let optionTypedCharacters: Set<String> = ["[", "]", "\\"]

    /// One press of `Esc` takes down one thing: the note card, then the
    /// on-canvas tool, then the viewer. A text field with the keyboard comes
    /// before all of them and never reaches here.
    private func escape() {
        // The card answers its own `Esc` once its field has the keyboard;
        // this is for the moment before, while the note is still being read.
        if showsNotePopover {
            closeNote()
            return
        }
        if develop.overlayTool != .none {
            develop.overlayTool = .none
            focusViewer()
            return
        }
        // Focus Mode's last layer is Focus Mode itself: back into the pane,
        // the photo still open there — the next `Esc` closes it.
        if presentation == .fullWindow, let onToggleFocusMode {
            onToggleFocusMode()
            return
        }
        playback.stop()
        model.close()
    }

    private func handle(_ press: KeyPress) -> KeyPress.Result {
        // Any active text input (note, tag editor, slider numeric entry, layer
        // or snapshot rename) owns the keyboard, whole. Every binding below is
        // a bare letter or an arrow — `x` rejects, `u` unrates, `5` rates five
        // — so a viewer that kept handling keys while somebody typed would
        // leak keystrokes onto the frame.
        guard !model.project.isEditingText, !Self.textHasKeyboard else { return .ignored }

        // A gradient being edited on the picture takes the arrows first: one
        // output pixel, ten with Shift. The clip and rating bindings below
        // keep every other arrow.
        if nudgeGradient(press) { return .handled }

        // Focus Pane navigation (`⌥⌘←/→/↑/↓`) belongs to the workspace, never
        // to the viewer's own `⌘←/→` video skip or `⌥↑/↓` day step.
        if press.modifiers.contains([.command, .option]),
           [.leftArrow, .rightArrow, .upArrow, .downArrow].contains(press.key) {
            return .ignored
        }

        // Named keys first, and deliberately with no modifier test in front of
        // them: `press.key` already says exactly which key this is.
        switch press.key {
        // Held with Command they skim the clip instead of leaving it — the
        // same jump `,` and `.` make, for a hand already on the arrows.
        case .leftArrow:
            if press.modifiers.contains(.command) {
                playback.skip(backward: true)
            } else {
                model.step(-1)
            }
            return .handled
        case .rightArrow:
            if press.modifiers.contains(.command) {
                playback.skip(backward: false)
            } else {
                model.step(1)
            }
            return .handled
        // `↑` rates, `↓` switches rendition, and both keep PLAN's day jump on
        // Option — the coarser navigation, and the rarer one.
        case .upArrow:
            if press.modifiers.contains(.option) {
                model.stepDay(-1)
            } else {
                model.raiseRating()
                wakeHeaderRow()
            }
            return .handled
        case .downArrow:
            if press.modifiers.contains(.option) {
                model.stepDay(1)
            } else {
                // The rendition actually switched (the returned bool): on a
                // frame where the two renderings are close the picture alone
                // would not say which one is on screen, and the strip's
                // rendition text now says so where its row puts it.
                model.toggleAlternateRendition()
                wakeHeaderRow()
            }
            return .handled
        // An on-canvas tool takes Return and Escape first: Escape ends the
        // crop, it does not also close the viewer.
        case .return where develop.overlayTool == .keystone:
            develop.applyKeystoneGuides()
            return .handled
        case .return where develop.overlayTool != .none:
            develop.overlayTool = .none
            return .handled
        // The window controller normally takes `Esc` before it gets here
        // (`ViewerKeyboard`); this is the same answer if it ever does not.
        case .escape:
            escape()
            return .handled
        // Swallowed. Tab moves keyboard focus, and in a mode that is nothing
        // but a picture and its key map there is nowhere for focus to
        // usefully go. Falling through to `.ignored` handed it to the focus
        // system, which moved the keyboard to the grid behind the viewer or
        // to the log badge's menu — with the focus ring deliberately
        // suppressed over the photograph, nothing on screen said where it had
        // gone, and every arrow key went dead until the frame was clicked.
        case .tab:
            return .handled
        // Delete or Backspace bins the frame on screen, as in the grid; the
        // confirmation comes first, and the viewer moves on once it leaves.
        case .delete, .deleteForward:
            guard press.modifiers.isDisjoint(with: [.command, .option, .control]),
                  let id = model.currentID
            else { return .ignored }
            model.tab?.requestDelete([id])
            return .handled
        case .space:
            if model.current?.kind == .video {
                playback.togglePlayback(muted: isMuted)
            } else {
                model.step(1)
            }
            return .handled
        default:
            break
        }

        // ⌘C, handled here and above the chord guard below, which would
        // otherwise swallow it.
        //
        // Deliberately not a `keyboardShortcut` and not a menu item: a menu key
        // equivalent is matched before the responder chain, so claiming ⌘C
        // there would take it from every text field in the window — the note
        // editors most of all, where it has to keep meaning "copy this text".
        // Inside `onKeyPress` the viewer only sees it when the viewer has
        // focus, which is the arbitration AppKit already does for us.
        //
        // ⌘ alone, exactly: ⇧⌘C is Copy Adjustments, and when that menu item
        // is disabled the chord falls through to here — where matching any
        // ⌘ chord whose characters lowercase to "c" copied the file instead.
        if press.modifiers.intersection([.command, .shift, .option, .control]) == .command,
           press.characters.lowercased() == "c" {
            guard let id = model.currentID else { return .handled }
            model.tab?.requestCopyFiles(for: [id])
            return .handled
        }

        // A chord no menu item claimed — ⌘1, ⌥M — must not fall through and rate
        // the frame or mute the clip. Tested against the three chord modifiers
        // by name rather than as "no modifiers at all": AppKit sends an arrow
        // key carrying `.function` and `.numericPad`, and SwiftUI passes both
        // through (measured: `press.modifiers.rawValue == 96` for `→`), so a
        // blanket test rejects every arrow key — the one binding the viewer
        // cannot afford to lose. Shift, caps lock and the keypad flag all stay
        // welcome: they are how some layouts produce the characters below.
        //
        // Option too, for exactly three characters: `[`, `]` and `\` exist on
        // a German keyboard only as ⌥5, ⌥6 and ⌥⇧7 (and behind ⌥ on several
        // other layouts), so refusing every ⌥ chord made brush size and
        // before/after unreachable there. Matched on the character the chord
        // *produced*, never on the key: a US ⌥[ produces "“" and is still
        // refused, and the ⌥ arrows were decided above, by `press.key`.
        let chordFree = press.modifiers.isDisjoint(with: [.command, .control, .option])
        let optionTyped = press.modifiers.isDisjoint(with: [.command, .control])
            && Self.optionTypedCharacters.contains(press.characters)
        guard chordFree || optionTyped else {
            return .ignored
        }

        // ⇧F: the viewer into Focus Mode, or back into its pane. Before the
        // switch below, where it would lowercase to `f` and go full screen.
        // The menu item normally takes it first (View ▸ Full-Window Focus);
        // this is the same answer while the menu is not in the way.
        if press.characters == "F", press.modifiers.contains(.shift), let onToggleFocusMode {
            onToggleFocusMode()
            return .handled
        }

        switch press.characters.lowercased() {
        // A rating states itself in the strip, and the strip is up only while
        // the row is: the key counts the pointer present so the answer can be
        // read, then the row leaves on its ordinary clock. The plain zero is
        // unrated, not a stored star count of zero — `Rating()`:
        // `Core`'s `nil` and zero are distinct facts, but the key map has
        // only ever meant the one thing (`u` writes the same), and a `0`
        // that wrote a rated-zero frame would have filter, summary and
        // sidecar telling a story the pill never showed.
        case "0":
            model.rate(Rating())
            wakeHeaderRow()
            return .handled
        case "1", "2", "3", "4", "5":
            model.rate(Rating(stars: Int(press.characters) ?? 0))
            wakeHeaderRow()
            return .handled
        case "x":
            model.rate(Rating(stars: nil, isRejected: true))
            wakeHeaderRow()
            return .handled
        case "u":
            model.rate(Rating())
            wakeHeaderRow()
            return .handled
        case "m":
            // On a still with a layer open, M is Show Mask; on a clip it
            // stays Mute. On an unlayered still it does nothing rather than
            // silently muting future clips.
            if !develop.isVideo, develop.activeLayerID != nil {
                layerState.showMask.toggle()
                return .handled
            }
            if model.current?.kind == .video {
                toggleMute()
                return .handled
            }
            return .ignored
        // Brush size while a mask is being painted.
        case "[", "]":
            guard develop.overlayTool == .mask else { return .ignored }
            let factor = press.characters == "[" ? 0.8 : 1.25
            let range = LayerEditState.radiusRange
            layerState.brushRadius = min(max(layerState.brushRadius * factor, range.lowerBound), range.upperBound)
            return .handled
        case "j":
            playback.shuttle(forward: false)
            return .handled
        case "k":
            playback.pause()
            return .handled
        case "l":
            playback.shuttle(forward: true)
            return .handled
        case ",":
            playback.skip(backward: true)
            return .handled
        case ".":
            playback.skip(backward: false)
            return .handled
        // The fine version of the same pair, on the same keys with Shift.
        case "<":
            playback.step(frames: -1)
            return .handled
        case ">":
            playback.step(frames: 1)
            return .handled
        case "i":
            // The same move the handle makes, so the two can never disagree.
            toggleInspectorPin()
            return .handled
        // `t` for text. `n` would be the obvious letter and is the wrong one:
        // it is next to `m` on every layout this app is used on, and the miss
        // mutes the clip you are trying to write about.
        case "t":
            guard model.currentID != nil else { return .handled }
            // Under Reduce Motion the card fades in without its scale.
            withMotion(.snappy(duration: 0.18), reduced: .easeOut(duration: ChromeTiming.quickFade)) {
                showsNotePopover = true
            }
            return .handled
        case "z":
            model.toggleZoom()
            return .handled
        // Before / after, Lightroom's key. Only while the canvas has the frame.
        case "\\":
            return develop.toggleBeforeAfter() ? .handled : .ignored
        // Before / after compare — split, then wipe. Lightroom's Y as well;
        // every guard lives inside the model, so a viewer where compare
        // cannot run simply does not consume the key's intent.
        //
        // Handled when the mode moved, whichever way: `cycleCompare()`
        // answers "is compare on now", so the third press — wipe to off —
        // read as unhandled and beeped although it had acted.
        case "y":
            let before = develop.compareMode
            develop.cycleCompare()
            guard develop.compareMode != before else { return .ignored }
            wakeHeaderRow()
            return .handled
        // The exposure warning, remembered across photos. Only where there
        // is a developed canvas to mark. W since 2026-11-30 (E was it).
        case "w":
            guard develop.source != nil else { return .ignored }
            develop.showsClipping.toggle()
            return .handled
        // Focus peaking, likewise. P since 2026-11-30 (F was it).
        case "p":
            guard develop.source != nil else { return .ignored }
            develop.showsFocusPeaking.toggle()
            return .handled
        // Full screen: the window's own toggle, the one View ▸ Enter Full
        // Screen (⌃⌘F) runs. Not a menu key equivalent: a bare letter there
        // would take the key from every text field. Escape keeps its viewer
        // meaning in full screen.
        case "f":
            guard !Self.textHasKeyboard, let window = NSApp.keyWindow else { return .ignored }
            window.toggleFullScreen(nil)
            return .handled
        // The Edit face, and back to exactly what was there before
        // (`EditFaceKey`); opens the panel if E is what needs it.
        case "e":
            guard !Self.textHasKeyboard else { return .ignored }
            develop.toggleEditFace(isPanelShown: model.showsInspector) { shown in
                // A pane's panel is the window's column, set as the grid sets
                // it; Focus Mode's pins or unpins its own.
                if embedsInspector { toggleInspectorPin() } else { model.showsInspector = shown }
            }
            return .handled
        // Crop on the picture, as Capture One's C.
        case "c":
            guard develop.canUseOverlay else { return .ignored }
            develop.overlayTool = develop.overlayTool == .crop ? .none : .crop
            return .handled
        // Keyboard Shortcuts reference window (also Help ▸ Keyboard Shortcuts, ⌘/).
        case "?":
            openWindow(id: KeyboardShortcutsView.windowID)
            return .handled
        default:
            return .ignored
        }
    }
}

/// How much of the viewer's own chrome is on screen — the picture, or
/// everything the pointer's movement asked for. It was three states: arriving
/// at a frame used to state something in a small form between the two, but
/// what arrives now states itself for good in the title band's row, so there
/// is nothing left worth being briefly on screen.
private enum Chrome {
    /// Nothing but the picture.
    case hidden
    /// Everything, because the pointer moved.
    case full

    var isVisible: Bool { self != .hidden }
}

/// Which panels the pointer is currently holding open by leaning on an edge.
///
/// Distinct from the pinned flags, and deliberately not persisted: a peek is
/// something you are doing right now, and a viewer that reopened a panel on
/// launch because you once brushed the edge would be remembering the wrong
/// thing.
private struct EdgePeek: Equatable {
    var inspector = false
    var filmstrip = false
}

/// Mutable without being observed, for the one value that changes on every
/// mouse move and must not invalidate anything.
private final class HoverPoint {
    var value: CGPoint?
}

/// Weak handle on the viewer's window: read-only AppKit state
/// (`inLiveResize`) at hover time. Written during attachment, read from
/// closures — never during a view update, so it is unobserved like `HoverPoint`.
@MainActor
final class WindowBox {
    weak var window: NSWindow?
    /// The probe itself, which has the viewer's frame: a pane viewer turns
    /// window points into its own coordinates through it.
    weak var view: NSView?
}

/// The probe that fills `WindowBox`, hung on the view's background like the
/// `HoverPoint`-friendly `GeometryReader` beside it.
private struct WindowProbe: NSViewRepresentable {
    let box: WindowBox

    func makeNSView(context: Context) -> NSView { Probe(box: box) }
    func updateNSView(_ view: NSView, context: Context) {}

    private final class Probe: NSView {
        let box: WindowBox

        init(box: WindowBox) {
            self.box = box
            super.init(frame: .zero)
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { nil }

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            box.window = window
            box.view = self
        }
    }
}

private struct UnavailableOverlay: View {
    let title: Text
    let detail: Text
    /// A last line, for what the frame is showing instead.
    var note: Text? = nil

    var body: some View {
        VStack(spacing: 6) {
            title.font(.headline)
            detail
                .font(.callout)
                .multilineTextAlignment(.center)
                .foregroundStyle(.secondary)
            if let note {
                note
                    .font(.callout)
                    .multilineTextAlignment(.center)
                    .foregroundStyle(.secondary)
            }
        }
        .padding(20)
        .glassCard()
        .padding(40)
    }
}


/// The inspector's handle, for the mode that has no toolbar to keep it in.
///
/// Tinted when the panel is pinned, so the button says which state it is in
/// rather than which way it would go — the same thing a toolbar's sidebar
/// toggle does, and the reason it can be a single glyph at all. A peek is
/// not pinned, and says so: the click that keeps it is still to come.
private struct InspectorToggle: View {
    /// Pinned: the panel takes the picture's width. Tinted, like a
    /// toolbar's sidebar toggle that is on.
    let isPinned: Bool
    /// On screen in either form. A peeked panel's handle sits bare on the
    /// panel like the pinned one's, but untinted: the panel is showing and
    /// not kept, and the click will keep it.
    let isOpen: Bool
    let toggle: () -> Void

    var body: some View {
        // Glass only while it is floating over the photograph, where a bare
        // glyph would be dark on a bright frame and gone. With the panel open
        // it is sitting *on* the panel and belongs to it — the same button the
        // toolbar shows, in the place the toolbar shows it — and a capsule
        // around it there would read as something stuck on top.
        ChromeButton(
            systemImage: "sidebar.trailing",
            help: isPinned ? String(localized: "Hide Inspector — I") : String(localized: "Show Inspector — I"),
            isProminent: isPinned,
            hasGlass: !isOpen,
            action: toggle
        )
    }
}

/// One small round control over the picture, in one definition — so the two in
/// the corner cannot drift into looking like two different kinds of thing.
private struct ChromeButton: View {
    let systemImage: String
    let help: String
    var isProminent: Bool = false
    var hasGlass: Bool = true
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: systemImage)
                .font(.system(size: 13, weight: .medium))
                .foregroundStyle(isProminent ? AnyShapeStyle(.tint) : AnyShapeStyle(.secondary))
                .frame(width: 26, height: 22)
                // The header's shared capsule line: the band's pills are 28
                // tall — the strip's capsule measured the same way — so the
                // glass gets the same 3-point inset around the glyph's own
                // 26×22 frame. The glyph, its hit target's centre and the
                // measured button position all stay where they were; only
                // the drawn capsule grows around them.
                .padding(3)
                // The whole capsule takes the click, glass or not: bare on
                // the open panel, a plain button hit-tests only what its
                // label draws, which left the glyph's own pixels.
                .contentShape(.capsule)
        }
        .buttonStyle(.plain)
        .focusable(false)
        .glassPill(isEnabled: hasGlass, interactive: true)
        .help(help)
        // The action name without the key: `.help` is the wording the tooltip
        // shows ("Close Full View — Esc"), which is not what a screen reader
        // should say. The ` — ` before the key is what the strings' own
        // formatting already uses.
        .accessibilityLabel(Text(verbatim: accessibilityName))
    }

    /// The help's first segment, before the ` — ` that names the key.
    private var accessibilityName: String {
        help.components(separatedBy: " — ").first ?? help
    }
}






/// What a pane's full view needs for its chain button.
struct ViewerLinkControl {
    struct Grid {
        let id: TabID
        let title: String
    }
    /// The grid this full view follows, nil while unlinked.
    let linkedGridID: TabID?
    /// The grid panes it could follow, for the button's menu.
    let grids: [Grid]
    /// Link to the grid focused last, or unlink.
    let toggle: () -> Void
    /// Link to this grid.
    let linkTo: (TabID) -> Void

    var isLinked: Bool { linkedGridID != nil }
}

/// The chain button: a corner capsule like `ChromeButton`, filled with the
/// accent while linked.
private struct LinkChainButton: View {
    let control: ViewerLinkControl

    var body: some View {
        Button(action: control.toggle) {
            Image(systemName: "link")
                .font(.system(size: 13, weight: control.isLinked ? .semibold : .medium))
                .foregroundStyle(control.isLinked ? AnyShapeStyle(.white) : AnyShapeStyle(.secondary))
                .frame(width: 26, height: 22)
                .padding(3)
                .contentShape(.capsule)
        }
        .buttonStyle(.plain)
        .focusable(false)
        // Linked, a solid accent capsule: a tinted glass all but vanished
        // over a dark surround, and "on" has to read at a glance.
        .background {
            if control.isLinked { Capsule().fill(Color.accentColor) }
        }
        .glassEffect(control.isLinked ? Glass.identity : Glass.regular.interactive(), in: .capsule)
        .help(control.isLinked
            ? String(localized: "Unlink from Grid — ⌥⌘L")
            : String(localized: "Link to Grid — ⌥⌘L"))
        .accessibilityLabel(control.isLinked ? Text("Unlink from Grid") : Text("Link to Grid"))
        .accessibilityAddTraits(control.isLinked ? .isSelected : [])
    }
}

/// The chrome's on-screen rhythms, named once.
///
/// Not one duration with many names — a fade wants a shorter life than a
/// slide, and a hold is a different kind of number altogether. What one table
/// buys is the absence of a zoo: before it, the same come-and-go existed as
/// 0.14 in one view and 0.15 in another's neighbour, two slides a hair apart,
/// and neither file could see the other had already decided.
enum ChromeTiming {
    /// A quiet come-and-go of something small over the picture: the
    /// transport's fade, the corner buttons', a track's knob growing.
    static let quickFade: Double = 0.15
    /// Furniture arriving into its place, or the transport row re-flowing
    /// around it (the shuttle badge taking its place):
    /// longer than a fade because a change of shape is read more carefully
    /// than a change of presence.
    static let panelSlide: Double = 0.22
    /// How long a pointer-summoned on-picture chrome lasts.
    static let revealHold: Double = 2
    /// How long a pointer at rest waits before the cursor hides — the same
    /// length as a reveal hold by coincidence of feel, kept its own case so
    /// the two could ever drift apart on purpose.
    static let cursorHold: Double = 2
    /// How long an edit tool's key hint stays over the picture — long enough
    /// to read while you orient, gone by the time the hand is working.
    static let toolHintHold: Double = 3
    /// How long leaning on an edge takes to open a peeked panel.
    static let peekDwell: Double = 0.180
    /// How long a peeked panel lingers after the pointer crosses away — long
    /// enough to span the gap between two adjacent controls, short enough that
    /// a panel you are done with does not stick.
    static let peekGrace: Double = 0.180
}

/// The surround's answer about light over dark for chrome that floats over
/// the photograph — withheld, not inverted, once that chrome belongs to other
/// furniture instead: the corner pair on the open panel sits on the panel's
/// own material and inherits its colour scheme, where answering for the
/// picture painted a dark glass capsule onto a light panel
/// (user's screenshot, 2026-10-14).
///
/// One `if`-less modifier: `isActive` selects which answer the environment
/// carries, never which subtree exists. A branch around the content is the
/// identity hazard `GlassPill`'s doc warns of — every panel open/close would
/// have remounted the whole corner pair (scrolled filmstrip state and all),
/// because the two branches are two different kinds of `some View`.
private struct SurroundScheme: ViewModifier {
    /// True while the chrome is not over the picture, and so must not answer.
    var isActive: Bool
    var isLight: Bool
    /// What the surrounding furniture already says — read, not re-declared:
    /// the modifier simply passes it through while inactive.
    @Environment(\.colorScheme) private var inherited

    func body(content: Content) -> some View {
        content.environment(
            \.colorScheme,
            isActive ? inherited : (isLight ? .light : .dark)
        )
    }
}

/// The viewer's chrome, in one definition: the system's Liquid Glass.
///
/// One modifier rather than many copies, so the transport controls, the
/// corner buttons, the RAW/JPG switch and the rating cannot drift into
/// looking like three different kinds of thing — and so the look is not
/// ours to maintain: the same call the app's own `ModePill` makes. The
/// surround decides light over dark (`.environment(\.colorScheme, …)` at
/// the call sites), not the system, for the same reason it always did.
struct GlassPill: ViewModifier {
    /// Off, the pill draws nothing. The off state is `.identity` glass, never
    /// a branch: the modifier's *type* is what keeps the view's identity, so
    /// a button whose glass comes and goes (`ChromeButton.hasGlass`) keeps
    /// its position in the tree — and keeps the press it is in — while the
    /// flag flips. An `if` around the modifier would rebuild it and lose
    /// that press.
    var isEnabled = true
    /// Whether the whole pill presses under the pointer. True for the
    /// single-button pills (the corner `ChromeButton`s): one control, so the
    /// pill is the control and its press is honest. False everywhere else by
    /// default — a transport bar, a strip, a dropdown or a row of segments
    /// pressing as one *pill* while a different control inside is the one
    /// being pressed reads as the wrong thing answering.
    var interactive = false

    func body(content: Content) -> some View {
        content.glassEffect(
            (isEnabled ? Glass.regular : .identity).interactive(interactive),
            in: .capsule)
    }
}

extension View {
    func glassPill(isEnabled: Bool = true, interactive: Bool = false) -> some View {
        modifier(GlassPill(isEnabled: isEnabled, interactive: interactive))
    }
}

/// A floating card over the picture, in one definition: `GlassPill` with a
/// card's corner instead of a capsule's. The materials were three recipes
/// whose only differences were accidents of which file wrote them; one glass
/// and one radius is what "a card in this app reads like" is.
struct GlassCard: ViewModifier {
    var isEnabled = true

    func body(content: Content) -> some View {
        content.glassEffect(
            isEnabled ? Glass.regular : Glass.identity,
            in: RoundedRectangle(cornerRadius: 12, style: .continuous))
    }
}

extension View {
    func glassCard(isEnabled: Bool = true) -> some View { modifier(GlassCard(isEnabled: isEnabled)) }
}



/// A drag-to-seek track.
///
/// A `Slider` would be less code and would take keyboard focus the moment it is
/// clicked, which costs the arrow keys. A drag gesture takes none.
private struct Scrubber: View {
    let playback: VideoPlaybackController
    let refocus: () -> Void
    /// Full in the transport over the picture; ignored in the flexing form.
    var minWidth: CGFloat = 120
    /// The panel-pill form: the scrubber gives up width instead of taking it —
    /// no floor of its own, first claim on whatever the row's fixed pieces
    /// leave over. The row there has to hold its *widest* state (playing,
    /// shuttle badge up, volume open) inside the 300-point panel, and on a
    /// long clip the `h:mm:ss` timecodes alone take 12 points more than their
    /// nominal width; a fixed minimum would make the row overflow where a
    /// flexing scrubber simply gets narrower. It never goes below about 46 in
    /// the worst case, so a scrubber you can still grip.
    var flexes = false

    @State private var draggingFraction: Double?
    @State private var isHovering = false

    private var isActive: Bool { isHovering || draggingFraction != nil }

    private var fraction: Double {
        if let draggingFraction { return draggingFraction }
        guard playback.duration > 0 else { return 0 }
        return min(max(playback.currentTime / playback.duration, 0), 1)
    }

    var body: some View {
        GeometryReader { geometry in
            let width = geometry.size.width
            let filled = max(0, min(width, width * fraction))
            ZStack(alignment: .leading) {
                Capsule()
                    .fill(.primary.opacity(0.18))
                Capsule()
                    .fill(.primary.opacity(0.85))
                    .frame(width: filled)
                // The knob only appears under the pointer. A permanent dot on a
                // review tool's playhead is one more thing between the eye and
                // the frame; on hover it is an obvious grab handle.
                Circle()
                    .fill(.white)
                    .shadow(color: .black.opacity(0.3), radius: 2, y: 1)
                    .frame(width: isActive ? 10 : 0, height: isActive ? 10 : 0)
                    .offset(x: filled - (isActive ? 5 : 0))
            }
            .frame(height: isActive ? 5 : 3)
            .frame(maxHeight: .infinity)
            // The knob growing is a scale: instant under Reduce Motion.
            .motionAnimation(.easeOut(duration: ChromeTiming.quickFade), value: isActive)
            // The whole strip is the target, not the three-pixel line: a
            // scrubber you have to aim at is one you stop using.
            .contentShape(Rectangle())
            .onHover { isHovering = $0 }
            .gesture(
                DragGesture(minimumDistance: 0)
                    .onChanged { value in
                        guard playback.duration > 0 else { return }
                        if draggingFraction == nil { playback.beginScrubbing() }
                        let position = min(max(value.location.x / max(width, 1), 0), 1)
                        draggingFraction = position
                        playback.seek(to: position * playback.duration, precise: false)
                    }
                    .onEnded { value in
                        guard playback.duration > 0 else { return }
                        let position = min(max(value.location.x / max(width, 1), 0), 1)
                        draggingFraction = nil
                        playback.endScrubbing(at: position * playback.duration)
                        refocus()
                    }
            )
        }
        // In the panel the grip is the row's full height (`FootHousing`).
        .frame(height: flexes ? FootHousing.transportRowHeight : 20)
        // Over the picture the track is its own width; in the panel it yields.
        .frame(minWidth: flexes ? nil : minWidth)
        .frame(maxWidth: flexes ? .infinity : nil)
        .layoutPriority(flexes ? 1 : 0)
        // A track over an unknown duration would be a lie, and a live clip on a
        // NAS spends a moment there before the asset answers.
        .opacity(playback.duration > 0 ? 1 : 0)
        // Drawn, so VoiceOver has to be told what it is: the playhead as one
        // adjustable element, its value spoken in words ("1 minute, 5
        // seconds of 3 minutes", not "1:05"), and each step the jump the `,`
        // and `.` keys make.
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text("Playback Position"))
        .accessibilityValue(Text(verbatim: TransportControls.spoken(playback.currentTime, of: playback.duration)))
        .accessibilityAdjustableAction { direction in
            switch direction {
            case .increment: playback.skip(backward: false)
            case .decrement: playback.skip(backward: true)
            @unknown default: break
            }
        }
        .accessibilityHidden(playback.duration <= 0)
    }
}

/// A clip's chrome: the transport, in the pill that only the pointer summons
/// (or a paused clip keeps), and nothing else.
///
/// The collapsed LOG/709 pill and the profile chip are gone from here — both
/// now live in the status strip, quiet text in the title band's row
/// instead of a pill that had to be summoned to be answered. What is left
/// is the one thing that needs to sit on the picture: play, timecode,
/// scrubber, volume. A paused clip still has this up, and `space` still works
/// it; a playing one lets it leave.
private struct VideoChrome: View {
    let playback: VideoPlaybackController
    let isMuted: Bool
    /// Bound, because the level is changed from inside the pill and read back
    /// out to the player and to defaults.
    @Binding var volume: Double
    /// Whether the pointer has asked for the transport.
    let isExpanded: Bool
    let onMute: () -> Void
    /// Clicking any control moves keyboard focus to it, which would cost the
    /// viewer its key map. Every interaction hands focus back.
    let refocus: () -> Void

    var body: some View {
        // The old pill grew from a collapsed LOG/709 switch into the
        // transport; without the switch there is no collapsed form, and
        // nothing at all when the transport is not asked for.
        if isExpanded {
            TransportControls(
                playback: playback,
                isMuted: isMuted,
                volume: $volume,
                onMute: onMute,
                refocus: refocus,
                compact: false
            )
            .buttonStyle(.plain)
            .focusable(false)
            .padding(.horizontal, 16)
            .padding(.vertical, 11)
            .glassPill()
            .frame(maxWidth: 640)
            .padding(.horizontal, 24)
            .padding(.bottom, 20)
        }
    }
}

/// A clip's compact transport in a panel's foot, eight points above the mode
/// switch: Focus Mode's floating panel, and the window's inspector column
/// while a viewer is up in a pane (`InspectorPaneRoot`). Nothing for a still,
/// a clip not loaded yet, or one the player refused.
///
/// Mute and volume are the viewer's own preferences, read and written here as
/// the viewer reads them, so the two homes can never disagree.
struct ViewerPanelTransport: View {
    let model: ViewerModel
    /// Hands the keyboard back to the viewer after a click.
    let refocus: () -> Void

    @AppStorage(AppSettings.Key.viewerMuted) private var isMuted = false
    @AppStorage(AppSettings.Key.volume) private var volume = 1.0

    private var playback: VideoPlaybackController { model.playback }

    var body: some View {
        if model.current?.kind == .video, playback.hasItem, playback.failedURL == nil {
            TransportControls(
                playback: playback,
                isMuted: isMuted,
                volume: $volume,
                onMute: {
                    isMuted.toggle()
                    playback.setMuted(isMuted)
                    refocus()
                },
                refocus: refocus,
                compact: true
            )
            .buttonStyle(.plain)
            .focusable(false)
            // The mode pill's measure: a 26-tall row in 3 points of
            // glass, 32 in all, so the foot's two capsules are one
            // height, and the scrubber's grip is the row's 26 rather
            // than its own 20. Ten points clear of each panel edge:
            // edge to edge it read as a rule across the panel, not as
            // a control on it (the user's screenshot, 2026-10-14).
            .frame(height: FootHousing.transportRowHeight)
            .padding(.horizontal, 12)
            .padding(.vertical, 3)
            .frame(maxWidth: .infinity)
            .glassPill()
            .padding(.horizontal, 10)
            // The level reaches the player from here too: a pane's viewer
            // hears the preference change, but Focus Mode's panel and the
            // window's column must not depend on which view is mounted.
            .onChange(of: volume) { _, level in playback.setVolume(level) }
        }
    }
}

/// Play state and volume, as one row — the transport's body without its pill,
/// so the same row can live over the picture and, in a compact width, in the
/// panel's bottom capsule.
struct TransportControls: View {
    let playback: VideoPlaybackController
    let isMuted: Bool
    @Binding var volume: Double
    let onMute: () -> Void
    let refocus: () -> Void
    /// The panel-pill form: tighter spacing, a scrubber that yields width
    /// (`flexes`), a narrower volume track. The controls and their behaviour
    /// are identical in both homes.
    let compact: Bool

    /// The smallest a click target in the transport may be, whatever its
    /// glyph draws: the play and mute icons are 16, their targets this.
    static let hitSize: CGFloat = 24

    var body: some View {
        HStack(spacing: compact ? 8 : 14) {
            Button {
                playback.togglePlayback(muted: isMuted)
                refocus()
            } label: {
                Image(systemName: playback.isPlaying ? "pause.fill" : "play.fill")
                    .font(.system(size: 14, weight: .semibold))
                    // Fixed, because the play and pause glyphs are different
                    // widths and everything after them would shift on each press.
                    .frame(width: 16, height: 16)
                    .contentTransition(.symbolEffect(.replace))
                    // The target is `hitSize` square — the row's whole 26 in
                    // the panel — while the row still lays out the glyph's
                    // 16: the negative padding hands the extra back, so the
                    // panel row, which has no width to spare
                    // (`Scrubber.flexes`), and the pill over the picture keep
                    // their measure, and only the clickable area grows.
                    .frame(width: Self.hitSize,
                           height: compact ? FootHousing.transportRowHeight : Self.hitSize)
                    .contentShape(.rect)
                    .padding(.horizontal, -(Self.hitSize - 16) / 2)
                    .padding(.vertical, compact ? 0 : -(Self.hitSize - 16) / 2)
            }
            .help(playback.isPlaying ? String(localized: "Pause — Space") : String(localized: "Play — Space"))
            .accessibilityLabel(playback.isPlaying ? Text("Pause") : Text("Play"))

            timecode(playback.currentTime)
            Scrubber(playback: playback, refocus: refocus, flexes: compact)
            timecode(playback.duration)

            if shuttleOn {
                // Shuttle says so when it is on: 8× reverse looks like a bug from
                // across the room otherwise.
                Text(shuttleGlyph)
                    .font(.caption2.weight(.semibold))
                    .padding(.horizontal, 6)
                    .padding(.vertical, 2)
                    .background(.tertiary, in: Capsule())
                    // "◀8×" read aloud is noise; the badge says it in words.
                    .accessibilityLabel(Text(verbatim: shuttleSpoken))
            }

            VolumeControl(
                isMuted: isMuted,
                volume: $volume,
                toggleMute: onMute,
                refocus: refocus,
                trackWidth: compact ? 44 : 64
            )
        }
        // The one thing that changes what the row's pieces take up — the
        // shuttle badge taking its place — squeezes the flexing scrubber
        // beside it; a width change landing under the pointer's own hand
        // reads as a jerk unless it is one motion. Every other change —
        // playback, a timecode tick — re-lays nothing here and is never
        // animated by this. (The volume track no longer unrolls; it is
        // always in the row.)
        .motionAnimation(.smooth(duration: ChromeTiming.panelSlide), value: shuttleOn)
    }

    private var shuttleOn: Bool { abs(playback.shuttleRate) != 1 }

    private var shuttleGlyph: String {
        let rate = "\(Int(abs(playback.shuttleRate)).formatted())×"
        return playback.shuttleRate < 0
            ? "\u{25C0}\u{FE0E}\(rate)"
            : "\(rate)\u{25B6}\u{FE0E}"
    }

    /// The badge's spoken form: "Shuttle, 8 times speed, reverse".
    private var shuttleSpoken: String {
        let rate = Int(abs(playback.shuttleRate))
        return playback.shuttleRate < 0
            ? String(localized: "Shuttle, \(rate) times speed, reverse")
            : String(localized: "Shuttle, \(rate) times speed, forward")
    }

    /// Fixed-width and monospaced: an elapsed time that changes width as the
    /// digits change makes the whole row twitch once a second.
    private func timecode(_ seconds: Double) -> some View {
        Text(TransportControls.formatted(seconds))
            .font(.caption.monospacedDigit())
            .foregroundStyle(.secondary)
            .frame(minWidth: 38)
            // The scrubber speaks both times in words; "0:05" read out
            // beside it would be the same fact twice, in digits.
            .accessibilityHidden(true)
    }

    /// A position in a clip in words, for VoiceOver: "1 minute, 5 seconds
    /// of 3 minutes", in the reader's language. `formatted` is the digits
    /// for the eye; a screen reader saying "one colon zero five" is not a
    /// time.
    static func spoken(_ seconds: Double, of duration: Double) -> String {
        String(localized: "\(spoken(seconds)) of \(spoken(duration))")
    }

    static func spoken(_ seconds: Double) -> String {
        guard seconds.isFinite, seconds >= 0 else { return "" }
        return Duration.seconds(Int64(seconds.rounded(.down)))
            .formatted(.units(allowed: [.hours, .minutes, .seconds], width: .wide))
    }

    /// `m:ss` under an hour, `h:mm:ss` over it. Frames are deliberately absent:
    /// this is a review tool, and a timecode nobody can act on is noise.
    static func formatted(_ seconds: Double) -> String {
        guard seconds.isFinite, seconds >= 0 else { return "–:––" }
        let total = Int(seconds.rounded(.down))
        let (hours, minutes, secs) = (total / 3600, (total / 60) % 60, total % 60)
        return hours > 0
            ? String(format: "%d:%02d:%02d", hours, minutes, secs)
            : String(format: "%d:%02d", minutes, secs)
    }
}
