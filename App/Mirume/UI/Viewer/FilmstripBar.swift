import AppKit
import Combine
import Foundation
import MirumeCore
import MirumeDB
import MirumeDevelop
import MirumeIngest
import SwiftUI

/// The strip of frames along one edge of the viewer — the bottom, or (the
/// default, since 2026-10) the left, a vertical column whose material runs the
/// window's full height, the way a macOS sidebar runs under the traffic
/// lights, while the scroll run itself starts clear of them.
///
/// Two states, and the difference between them is who is in charge. Peeked, it
/// is something you summoned by pushing the pointer at an edge and it floats
/// over the picture until you leave — a glance at where you are, costing the
/// frame nothing permanent. Pinned, it is furniture: it stops floating, the
/// picture gives up the room, and it is there tomorrow too.
///
/// Both homes of both edges are the same set of gestures: a wheel runs along
/// it, the current frame stays followed, and its inner edge is dragged to
/// resize — its height at the bottom, its width at the left, each a stored
/// number of its own so a drag in one home does not have to learn the other's.
struct FilmstripBar: View {
    /// Which edge the strip sits on. Its own stored type so the persisted
    /// value needs no mapping: `AppSettings.Key.filmstripEdge`.
    enum Edge: String { case bottom, left }

    let model: ViewerModel
    /// The window's tabs, for "Open in New Tab" and "Open in Split".
    @Environment(WorkspaceController.self) private var workspace
    let isPinned: Bool
    let togglePin: () -> Void
    /// Which edge this strip sits on. The layout turns on it; nothing else.
    let edge: Edge
    /// Move the strip to the other edge. Offered beside the pin — the one
    /// standing choice about the strip's shape, reachable where the strip is.
    let toggleEdge: () -> Void
    /// How far down the scroll run starts, in points the *material* claims
    /// but the tiles do not: 0 at the bottom edge, and at the left the title
    /// strip's clearance. The material runs the column's full height — a
    /// sidebar-like column with a notch of window background at the top was
    /// the bug — so the inset is the scroll content's own top padding rather
    /// than a spacer above the bar, and the controls and divider below are
    /// none of its business.
    var topInset: CGFloat = 0
    /// Handed back so a click in the strip does not leave the arrows dead.
    let refocus: () -> Void
    /// The strip's own dimension: its height at the bottom edge, its width at
    /// the left. Bound rather than passed, since the resize drag writes it.
    @Binding var size: Double
    /// True while the inner edge is being dragged. A peeked strip is held open
    /// by the pointer being inside it, and dragging its edge outward moves the
    /// pointer out of it by definition — so the viewer has to be told to stop
    /// asking where the pointer is until the drag is done.
    let onResizing: (Bool) -> Void
    /// Where the drag started from. Nil except during one.
    @State private var dragStartSize: Double?
    /// The `NSScrollView` SwiftUI made for the strip, found once it exists.
    @State private var scroller = ScrollerBox()
    /// Watches for the wheel before AppKit dispatches it. See `installWheel`.
    @State private var wheelMonitor: Any?
    @State private var hoveringResizeHandle = false

    /// Tall enough for a legible frame, short enough to be worth overlaying a
    /// photograph with — and the default somebody drags away from.
    static let defaultHeight: Double = 92
    /// Below the first, a thumbnail is a smudge; above the second, the strip is
    /// no longer a strip.
    static let minHeight: Double = 64
    static let maxHeight: Double = 260
    /// The left column's width, stored separately: 116 gives the same tile
    /// height the bottom strip's 92 does, which is the scale a first-run eye
    /// already reads.
    static let defaultWidth: Double = 116
    /// The width clamps keep the *tile* inside the bounds a legible tile has
    /// at the bottom edge: 70 keeps the tile above the 28-point smudge floor,
    /// 336 keeps it under the 260-point ceiling, both derived from the tile's
    /// own 4:3 plus the strip's `tileMargin`.
    static let minWidth: Double = 70
    static let maxWidth: Double = 336

    private var isLeft: Bool { edge == .left }

    /// Two kinds of room, named apart because they are not the same number
    /// and never were.
    ///
    /// `scrollInset` is the only padding the strip actually applies: 12
    /// points at each end of the scroll run, so the first tile of a run
    /// starts a breath in from where the run begins.
    ///
    /// `tileMargin` is *not* padding. It is the clearance a tile keeps across
    /// the strip — its height at the bottom edge, its width at the left,
    /// through `tileHeight`'s arithmetic — chosen for the current frame's
    /// tint highlight and the divider's band to read around it. The strip
    /// applies no padding on that axis; the tile simply does not take the
    /// whole of what is there.
    static let scrollInset: CGFloat = 12
    static let tileMargin: CGFloat = 32

    /// What is left for the tile once its margin is taken.
    ///
    /// Per edge, from that edge's own stored dimension. The left column reads
    /// *width*, and the tile keeps its 4:3: of the `tileMargin` points, the
    /// width left over is the tile's width, so its height is three quarters
    /// of the rest.
    private var tileHeight: CGFloat {
        if isLeft { return max(28, (size - Self.tileMargin) * 3 / 4) }
        return max(28, size - Self.tileMargin)
    }
    /// Uniform tiles rather than each frame's own aspect. A strip whose cells
    /// change width as portrait and landscape alternate cannot be scanned —
    /// the eye tracks a rhythm, and a ragged one is what it notices instead of
    /// the pictures.
    private var tileWidth: CGFloat { (tileHeight * 4 / 3).rounded() }

    var body: some View {
        Group {
            if isLeft {
                column
                    .frame(width: size)
                    .background(.thickMaterial)
                    // The inner edge is this strip's trailing one; the resize
                    // grip lives on it exactly as the top edge does for a
                    // strip at the bottom.
                    .overlay(alignment: .trailing) { HStack { Divider() } }
                    .overlay(alignment: .trailing) { resizeHandle }
            } else {
                row
                    .frame(height: size)
                    .background(.thickMaterial)
                    .overlay(alignment: .top) { Divider() }
                    .overlay(alignment: .top) { resizeHandle }
            }
        }
        .onAppear { installWheel() }
        .onDisappear {
            if let wheelMonitor { NSEvent.removeMonitor(wheelMonitor) }
            wheelMonitor = nil
            if hoveringResizeHandle {
                hoveringResizeHandle = false
                NSCursor.arrow.set()
            }
        }
    }

    /// The bottom strip, exactly as it has always been.
    private var row: some View {
        HStack(spacing: 0) {
            scrollContent(horizontal: true)
                .frame(maxHeight: .infinity)

            Divider()
            controlsColumn(vertical: false)
        }
    }

    /// The left strip: the same tiles stacked, the same controls at the
    /// column's far end — at the *bottom*, deliberately, so they never sit in
    /// the traffic lights' corner.
    private var column: some View {
        VStack(spacing: 0) {
            scrollContent(horizontal: false)
                .frame(maxWidth: .infinity)

            Divider()
            controlsColumn(vertical: true)
        }
    }

    /// The scrolling tiles. Same list, two axes; a `LazyVStack` in a vertical
    /// strip culls exactly as a `LazyHStack` does, so every behaviour the
    /// bottom strip has — the warm cache, the prefetch, the following — is
    /// this loop's, whichever way it runs.
    @ViewBuilder
    private func scrollContent(horizontal: Bool) -> some View {
        ScrollViewReader { proxy in
            Group {
                if horizontal {
                    scrollBody { LazyHStack(spacing: 6) { tiles } .padding(.horizontal, Self.scrollInset) }
                } else {
                    // The run starts a breath in — plus the corner the
                    // material claims for the window's own furniture, when
                    // this is the left column under the title strip.
                    scrollBody {
                        LazyVStack(spacing: 6) { tiles }
                            .padding(.top, Self.scrollInset + topInset)
                            .padding(.bottom, Self.scrollInset)
                    }
                }
            }
            // Follows the arrows. Culling is a keyboard job and the strip
            // is the readout, so it has to go where the keys go — a strip
            // showing where you were two hundred frames ago is a lie about
            // where you are.
            .onChange(of: model.currentID) { _, id in
                guard let id else { return }
                // Under Reduce Motion the strip jumps to the frame instead.
                withMotion(.snappy(duration: ChromeTiming.panelSlide)) { proxy.scrollTo(id, anchor: .center) }
            }
            .onAppear {
                guard let id = model.currentID else { return }
                proxy.scrollTo(id, anchor: .center)
            }
        }
    }

    private func scrollBody(@ViewBuilder content: () -> some View) -> some View {
        ScrollView(isLeft ? .vertical : .horizontal, showsIndicators: false) {
            content()
                // Inside the scrolling content, deliberately: the probe
                // finds its `enclosingScrollView`, and from outside — as a
                // background of the `ScrollView` itself — it is a sibling
                // and finds nothing.
                .background { ScrollTuning(box: scroller, edge: edge) }
        }
    }

    @ViewBuilder
    private var tiles: some View {
        ForEach(model.items, id: \.id) { item in
            let rating = model.project.ratingOverrides[item.id] ?? item.rating
            let isEdited = model.tab?.editedTiles[item.id] != nil
            FilmstripThumb(
                item: item,
                provider: model.provider,
                isCurrent: item.id == model.currentID,
                rating: rating,
                isEdited: isEdited,
                hasNote: model.project.notedIDs.contains(item.id),
                copyGroup: model.tab?.contents.copyGroups[item.id],
                isLeft: isLeft,
                size: CGSize(width: tileWidth, height: tileHeight)
            )
            .id(item.id)
            .contextMenu {
                Button("Open in New Tab") { openInNewTab(item.id) }
                Button("Open in Split Right") { openInSplit(item.id, direction: .right) }
                Button("Open in Split Down") { openInSplit(item.id, direction: .bottom) }
                Button("Open in New Window") { model.openInNewWindow(item.id) }
            }
            .overlay { MiddleClickCatcher { openInNewTab(item.id) } }
            // Dragged 6 pt, the frame goes to another pane, tab strip or
            // window (§4.4, D8); a click, the menu and the middle button
            // reach the tile beneath.
            .overlay { dragInitiator(for: item) }
            .onTapGesture {
                model.select(item.id)
                refocus()
            }
            // A tap-gesture control reads as nothing to VoiceOver: it is a
            // button that picks this frame, and the current frame is the
            // selected one.
            // One element per tile — the thumbnail and its marks are one
            // thing — whose value is what the marks say, and whose press
            // is the tap.
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(Text(verbatim: item.filename))
            .accessibilityValue(Text(verbatim: spokenMarks(for: item, rating: rating, isEdited: isEdited)))
            .accessibilityAddTraits(item.id == model.currentID ? [.isButton, .isSelected] : .isButton)
            .accessibilityAction {
                model.select(item.id)
                refocus()
            }
        }
    }

    /// A tile's drag: the frame, with the set the viewer walks when it is
    /// confined to one (as "Open in New Window" hands it on).
    private func dragInitiator(for item: Asset) -> some View {
        AssetDragInitiator(
            sourceTabID: model.tab?.id,
            primaryID: item.id,
            assetIDs: { [model] in
                model.isRestrictedToSelection ? model.items.map(\.id) : [item.id]
            },
            thumbnail: { [provider = model.provider] in provider.cached(item.id)?.image },
            isEnabled: !hoveringResizeHandle && dragStartSize == nil
        )
    }

    /// A frame of the strip in a tab of its own.
    private func openInNewTab(_ id: AssetID) {
        guard let tab = model.tab else { return }
        workspace.openTab(config: viewerConfig(for: id, in: tab))
    }

    /// The same, in a new pane beside this viewer's own.
    private func openInSplit(_ id: AssetID, direction: SplitDirection) {
        guard let tab = model.tab else { return }
        workspace.openInSplit(
            config: viewerConfig(for: id, in: tab),
            targetLeafID: workspace.tree.leaf(containing: tab.id)?.id,
            direction: direction
        )
    }

    /// Confined as "Open in New Window" is: a viewer walking a selection
    /// hands the selection on.
    private func viewerConfig(for id: AssetID, in tab: WorkspaceTabModel) -> InitialViewConfig {
        let within = model.isRestrictedToSelection ? Set(model.items.map(\.id)) : []
        return tab.viewerConfig(item: id, within: within)
    }

    /// What a tile's marks say, in words: the video badge, the rating, the
    /// edit mark, the note — empty for an unmarked still, whose tile draws
    /// nothing either.
    private func spokenMarks(for item: Asset, rating: Rating, isEdited: Bool) -> String {
        [
            item.kind == .video ? String(localized: "Video") : "",
            RatingSpeech.spoken(rating, includesUnrated: false),
            isEdited ? String(localized: "Edited") : "",
            model.project.notedIDs.contains(item.id) ? String(localized: "Has a note") : "",
        ]
        .filter { !$0.isEmpty }
        .joined(separator: ", ")
    }

    /// The pin and the edge toggle, side by side at whichever edge's end the
    /// strip finishes. In the left column their hit frames are 26 points
    /// wide — `ChromeButton`'s own width for a control of this kind — because
    /// at the strip's 70-point minimum the 34s of before left the pair one
    /// point from the wall, flush against the divider. In the bottom strip
    /// width is free, and the pair keeps its full 34.
    ///
    /// Both heights stay: 34 in the column, the strip's whole height at the
    /// bottom.
    @ViewBuilder
    private func controlsColumn(vertical: Bool) -> some View {
        HStack(spacing: 0) {
            edgeToggle(ofSize: vertical ? 34 : size)
            pin(ofSize: vertical ? 34 : size)
        }
    }

    /// The pair's hit-frame width: narrow where the strip is a column whose
    /// min is hard, free where the strip runs across the window.
    private var controlWidth: CGFloat { isLeft ? 26 : 34 }

    /// Makes a plain wheel run along the strip.
    ///
    /// A strip is horizontal and a wheel is vertical, and AppKit only converts
    /// one to the other when the device claims horizontal intent — so the
    /// events fell straight past the strip to the picture underneath and
    /// stepped the media instead. One gesture, the wrong thing moving.
    ///
    /// A local monitor rather than a `scrollWheel` override, because there is
    /// nothing here to override: SwiftUI owns the scroll view and its host, and
    /// the only view of ours in that chain is a probe with no children. The
    /// monitor sees the event before dispatch, and answers only for the strip's
    /// own rectangle — everything else is handed straight back untouched.
    private func installWheel() {
        guard wheelMonitor == nil else { return }
        wheelMonitor = NSEvent.addLocalMonitorForEvents(matching: .scrollWheel) { event in
            guard let scroll = scroller.view,
                  scroll.window === event.window,
                  !scroll.isHiddenOrHasHiddenAncestor
            else { return event }
            let local = scroll.convert(event.locationInWindow, from: nil)
            guard scroll.bounds.contains(local) else { return event }

            // A wheel reports lines, a trackpad reports points. Either can mean
            // "along the strip", and the axis-native delta wins when there is
            // one — a trackpad user swiping along the strip means along it.
            // Mirrored for the left strip: there the wheel's own axis is the
            // strip's, and the sideways swipe is the stranger.
            func along(_ native: CGFloat, sideways: CGFloat) -> CGFloat {
                if native != 0 { return native }
                return event.hasPreciseScrollingDeltas ? sideways : sideways * 24
            }
            let d: CGFloat
            if isLeft {
                d = along(event.scrollingDeltaY, sideways: event.scrollingDeltaX)
            } else {
                d = along(event.scrollingDeltaX, sideways: event.scrollingDeltaY)
            }
            guard d != 0 else { return event }

            let clip = scroll.contentView
            let span = isLeft
                ? (scroll.documentView?.frame.height ?? 0)
                : (scroll.documentView?.frame.width ?? 0)
            let limit = max(0, span - (isLeft ? clip.bounds.height : clip.bounds.width))
            var origin = clip.bounds.origin
            if isLeft {
                origin.y = min(max(origin.y - d, 0), limit)
            } else {
                origin.x = min(max(origin.x - d, 0), limit)
            }
            clip.scroll(to: origin)
            scroll.reflectScrolledClipView(clip)
            return nil
        }
    }

    /// The inner edge, draggable.
    ///
    /// A hit area taller than the line it sits on, because a one-point target
    /// is one nobody finds. It is invisible until the pointer is over it — a
    /// permanent grip line across the top of the strip would be one more piece
    /// of furniture in a view that is trying to be a photograph.
    @ViewBuilder
    private var resizeHandle: some View {
        if isLeft {
            Rectangle()
                .fill(.clear)
                .frame(width: 10)
                .contentShape(Rectangle())
                .onHover { hovering in
                    hoveringResizeHandle = hovering
                    if hovering { NSCursor.resizeLeftRight.set() } else { NSCursor.arrow.set() }
                }
                .gesture(
                    DragGesture(minimumDistance: 0, coordinateSpace: .global)
                        .onChanged { value in
                            if dragStartSize == nil { onResizing(true) }
                            // Measured from the width the drag *started* at,
                            // not from the current one — the same cumulative
                            // translation, applied the same once-only way.
                            let start = dragStartSize ?? size
                            if dragStartSize == nil { dragStartSize = start }
                            // Rightward drag makes it wider: the inner edge
                            // follows the pointer.
                            let proposed = start + value.translation.width
                            size = min(max(proposed, Self.minWidth), Self.maxWidth)
                        }
                        .onEnded { _ in
                            dragStartSize = nil
                            onResizing(false)
                            refocus()
                        }
                )
        } else {
            Rectangle()
                .fill(.clear)
                .frame(height: 10)
                .contentShape(Rectangle())
                .onHover { hovering in
                    hoveringResizeHandle = hovering
                    if hovering { NSCursor.resizeUpDown.set() } else { NSCursor.arrow.set() }
                }
                .gesture(
                    DragGesture(minimumDistance: 0, coordinateSpace: .global)
                        .onChanged { value in
                            if dragStartSize == nil { onResizing(true) }
                            // Measured from the size the drag *started* at, not
                            // from the current one. `translation` is cumulative, so
                            // applying it to a size that is itself already moving
                            // squares the movement — the edge ran away from the
                            // pointer and juddered, which is what "flaky and not
                            // synchronous with the cursor" is.
                            let start = dragStartSize ?? size
                            if dragStartSize == nil { dragStartSize = start }
                            // Upward drag makes it taller: the edge follows the
                            // pointer rather than the other way round.
                            let proposed = start - value.translation.height
                            size = min(max(proposed, Self.minHeight), Self.maxHeight)
                        }
                        .onEnded { _ in
                            dragStartSize = nil
                            onResizing(false)
                            refocus()
                        }
                )
        }
    }

    private func pin(ofSize: CGFloat) -> some View {
        Button {
            togglePin()
            refocus()
        } label: {
            Image(systemName: isPinned ? "pin.fill" : "pin")
                .font(.system(size: 13, weight: .medium))
                .foregroundStyle(isPinned ? AnyShapeStyle(.tint) : AnyShapeStyle(.secondary))
                // Fixed, because the two glyphs are different widths and the
                // strip beside them would shift on every press.
                .frame(width: controlWidth, height: ofSize)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .focusable(false)
        .help(isPinned
            ? String(localized: "Unpin the filmstrip — it will hide again")
            : String(localized: "Pin the filmstrip — the picture makes room for it"))
        // The action, not the tooltip: the help's wording carries its reason,
        // which is not what a screen reader should say.
        .accessibilityLabel(isPinned ? Text("Unpin the filmstrip") : Text("Pin the filmstrip"))
    }

    /// The strip's edge, moveable: the glyph names the edge it will *go* to,
    /// the way the pin names no state at all. Same keys as the View-menu item,
    /// because it is the same choice.
    private func edgeToggle(ofSize: CGFloat) -> some View {
        Button {
            toggleEdge()
            refocus()
        } label: {
            Image(systemName: isLeft ? "arrow.down.to.line" : "arrow.left.to.line")
                .font(.system(size: 13, weight: .medium))
                .foregroundStyle(.secondary)
                .frame(width: controlWidth, height: ofSize)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .focusable(false)
        .help(isLeft
            ? String(localized: "Filmstrip at Bottom")
            : String(localized: "Filmstrip on Left"))
        .accessibilityLabel(isLeft
            ? Text("Filmstrip at Bottom")
            : Text("Filmstrip on Left"))
    }
}

/// Reaches the `NSScrollView` SwiftUI made, to let a plain wheel run along it.
///
/// A strip is a horizontal thing and a wheel is a vertical gesture, and AppKit
/// only translates one into the other when it is sure there is nothing vertical
/// to scroll. Left to its defaults the strip ignored the wheel entirely — the
/// event fell through to the picture underneath and stepped the media instead,
/// so one gesture moved the wrong thing.
private struct ScrollTuning: NSViewRepresentable {
    let box: ScrollerBox
    let edge: FilmstripBar.Edge

    func makeNSView(context: Context) -> NSView { Probe(box: box, edge: edge) }
    func updateNSView(_ view: NSView, context: Context) {}

    private final class Probe: NSView {
        let box: ScrollerBox
        let edge: FilmstripBar.Edge

        init(box: ScrollerBox, edge: FilmstripBar.Edge) {
            self.box = box
            self.edge = edge
            super.init(frame: .zero)
        }

        @available(*, unavailable)
        required init?(coder: NSCoder) { nil }

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            guard let scroll = enclosingScrollView else { return }
            box.view = scroll
            // No give on the strip's cross axis for a wheel component to be
            // spent on, and no axis-locking to insist a gesture along the
            // strip stays along it.
            if edge == .left {
                scroll.horizontalScrollElasticity = .none
                scroll.hasHorizontalScroller = false
            } else {
                scroll.verticalScrollElasticity = .none
                scroll.hasVerticalScroller = false
            }
            scroll.usesPredominantAxisScrolling = false
        }
    }
}

/// A weak handle on SwiftUI's scroll view, so the wheel monitor has something
/// to scroll. Reference type on purpose: it is written from AppKit during
/// layout and read from a closure, and neither is a view update.
@MainActor
final class ScrollerBox {
    weak var view: NSScrollView?
}

/// One frame in the strip.
///
/// Draws the grid's cached tile and asks for nothing else. The cache is already
/// warm for everything the user has scrolled past, so the common case costs a
/// dictionary lookup, and the uncommon one is the same request the grid would
/// have made anyway.
private struct FilmstripThumb: View {
    let item: Asset
    let provider: ThumbnailProvider
    let isCurrent: Bool
    let rating: Rating
    let isEdited: Bool
    let hasNote: Bool
    let copyGroup: GridContents.CopyGroupPosition?
    let isLeft: Bool
    let size: CGSize

    @State private var image: CGImage?

    var body: some View {
        ZStack {
            if let image {
                Image(decorative: image, scale: 1, orientation: .up)
                    .resizable()
                    // Fill, not fit: a uniform tile with a fitted picture in it
                    // is mostly background, and background is not what anyone
                    // is scanning the strip for.
                    .aspectRatio(contentMode: .fill)
            } else {
                Rectangle().fill(.quaternary)
            }
        }
        .frame(width: size.width, height: size.height)
        .clipShape(RoundedRectangle(cornerRadius: 3))
        .overlay(alignment: isLeft ? .leading : .top) { groupRail }
        .overlay(alignment: .topTrailing) { copyBadge }
        .overlay {
            if isCurrent {
                RoundedRectangle(cornerRadius: 3).strokeBorder(.tint, lineWidth: 2)
            }
        }
        // Videos say so, the way the grid's tiles do — at this size a still
        // frame from a clip is indistinguishable from a photograph.
        .overlay(alignment: .bottomTrailing) {
            if item.kind == .video {
                Image(systemName: "video.fill")
                    .font(.system(size: 8))
                    .foregroundStyle(.white)
                    .padding(2)
                    .background(.black.opacity(0.55), in: RoundedRectangle(cornerRadius: 3))
                    .padding(3)
            }
        }
        // What has been *said* about this frame, at the only fidelity a tile
        // this size can carry: that there is something. One star rather than
        // five — at 60 points five stars are five smudges, and the question the
        // strip answers is "have I dealt with this one", not "what did I give
        // it". The full count is one arrow key away, in the pill that exists
        // for it.
        .overlay(alignment: .bottomLeading) { marks }
        .opacity(item.isMissing ? 0.4 : 1)
        // Keyed on the id: `LazyHStack` reuses these as it scrolls, and a task
        // keyed on nothing would keep the picture of whatever the view used to
        // be showing.
        .task(id: item.id) { await load(resetOnMiss: true) }
        .onChange(of: isEdited) { _, _ in
            if let cached = provider.cached(item.id) {
                image = cached.image
            } else {
                Task { await load(resetOnMiss: false) }
            }
        }
        // Live edit previews update the cached tile while the viewer is open;
        // refresh immediately so the filmstrip stays in sync with the canvas.
        .onReceive(NotificationCenter.default.publisher(for: .liveTilesChanged, object: provider)) { note in
            // Grid-only `\` before/after toggles carry a `windowID` and do not
            // change the edited thumbnail shown in the viewer filmstrip.
            guard note.userInfo?["windowID"] == nil,
                  let ids = note.userInfo?["ids"] as? Set<AssetID>, ids.contains(item.id)
            else { return }
            if let cached = provider.cached(item.id) {
                image = cached.image
            } else {
                Task { await load(resetOnMiss: false) }
            }
        }
    }

    @ViewBuilder
    private var groupRail: some View {
        if let copyGroup {
            let color = Color.accentColor.opacity(0.8)
            if isLeft {
                Rectangle()
                    .fill(color)
                    .frame(width: 3)
                    .padding(.vertical, copyGroup == .middle ? -3 : 0)
                    .padding(.top, copyGroup == .trailing ? -3 : 0)
                    .padding(.bottom, { if case .leading = copyGroup { return -3 }; return 0 }())
            } else {
                Rectangle()
                    .fill(color)
                    .frame(height: 3)
                    .padding(.horizontal, copyGroup == .middle ? -3 : 0)
                    .padding(.leading, copyGroup == .trailing ? -3 : 0)
                    .padding(.trailing, { if case .leading = copyGroup { return -3 }; return 0 }())
            }
        }
    }

    @ViewBuilder
    private var copyBadge: some View {
        if let number = item.copyNumber {
            HStack(spacing: 2) {
                Image(systemName: "square.on.square")
                Text("\(number)")
            }
            .font(.system(size: 8, weight: .semibold))
            .foregroundStyle(.white)
            .padding(.horizontal, 3)
            .padding(.vertical, 1.5)
            .background(.black.opacity(0.55), in: RoundedRectangle(cornerRadius: 3))
            .padding(3)
        } else if case .leading(let count) = copyGroup, count > 1 {
            HStack(spacing: 2) {
                Image(systemName: "square.on.square.fill")
                Text("\(count)")
            }
            .font(.system(size: 8, weight: .semibold))
            .foregroundStyle(.white)
            .padding(.horizontal, 3)
            .padding(.vertical, 1.5)
            .background(.black.opacity(0.55), in: RoundedRectangle(cornerRadius: 3))
            .padding(3)
        }
    }

    @ViewBuilder
    private var marks: some View {
        let starred = (rating.stars ?? 0) >= 1
        if starred || rating.isRejected || isEdited || hasNote {
            HStack(spacing: 2) {
                if rating.isRejected {
                    Image(systemName: RatingMark.reject.systemImage)
                        .foregroundStyle(RatingMark.reject.colour)
                } else if starred {
                    Image(systemName: RatingMark.star.systemImage)
                        .foregroundStyle(RatingMark.star.colour)
                }
                if isEdited {
                    Image(systemName: "slider.horizontal.3")
                        .foregroundStyle(.white)
                }
                if hasNote {
                    Image(systemName: RatingMark.note.systemImage)
                        .foregroundStyle(RatingMark.note.colour)
                }
            }
            .font(.system(size: 8, weight: .bold))
            .padding(.horizontal, 3)
            .padding(.vertical, 2)
            // Its own backing, because these sit on whatever the photograph
            // happens to be and a yellow star on a bright sky is not a signal.
            .background(.black.opacity(0.55), in: RoundedRectangle(cornerRadius: 3))
            .padding(3)
        }
    }

    private func load(resetOnMiss: Bool) async {
        if let cached = provider.cached(item.id) {
            image = cached.image
            return
        }
        if resetOnMiss { image = nil }
        // Below the grid's own tiles deliberately. The strip is orientation,
        // not the thing being looked at, and on a NAS it must never be what a
        // full-resolution read is queued behind.
        let decoded = await provider.image(for: item, priority: .prefetchThumbnail)
        guard !Task.isCancelled else { return }
        image = decoded?.image
    }
}
