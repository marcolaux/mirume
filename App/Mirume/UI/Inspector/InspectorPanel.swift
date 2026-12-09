import MirumeCore
import MirumeDB
import SwiftUI

/// The right-hand panel in either face: Info (everything known about the
/// frame) or Edit (how it is developed), switched by the same glass pill the
/// sidebar uses, mounted permanently at the panel's foot.
///
/// Mounted by both hosts, the grid's inspector column and the viewer's panel,
/// so the mode carries across opening and closing the viewer.
///
/// `header` and `footer` are the two satellites the viewer hangs on the
/// panel: the status strip's slim header row above both faces, and the clip
/// transport's own capsule above the mode switch. The grid's panel passes
/// neither and keeps only the mode switch it always had.
extension EnvironmentValues {
    /// False while the panel's host has it out of sight — the library
    /// window's inspector column collapsed — so the faces start no reads for
    /// it. The viewer only mounts its panel while it is open.
    @Entry var inspectorIsShown = true
}

struct InspectorPanel<Header: View, Footer: View>: View {
    let model: LibraryProjectModel
    let item: Asset?
    /// Full selection in grid order when multiple items are selected, for the
    /// Finder-style summarized Info sidebar. Empty for single-item inspection.
    var selectedItems: [Asset] = []
    let selectionCount: Int
    /// Total bytes of a multi-item selection, for its summary.
    var selectionSize: Int64 = 0
    var topPadding: CGFloat = 0
    /// Trailing inset for the header row and its rule: defaults to
    /// `FootHousing.cornerPairWidth` (Focus Mode's close + pin pair), or
    /// `FootHousing.windowChromeButtonWidth` in the library window's inspector
    /// column where `WindowChromeController` places the inspector toggle.
    var headerTrailingInset: CGFloat = FootHousing.cornerPairWidth
    var onInteraction: () -> Void = {}
    var onSetSelectionColorLabel: ((ColorLabel?) -> Void)? = nil
    @ViewBuilder var header: () -> Header
    @ViewBuilder var footer: () -> Footer

    init(
        model: LibraryProjectModel,
        item: Asset?,
        selectedItems: [Asset] = [],
        selectionCount: Int,
        selectionSize: Int64 = 0,
        topPadding: CGFloat = 0,
        onInteraction: @escaping () -> Void = {},
        onSetSelectionColorLabel: ((ColorLabel?) -> Void)? = nil
    ) where Header == EmptyView, Footer == EmptyView {
        self.model = model
        self.item = item
        self.selectedItems = selectedItems
        self.selectionCount = selectionCount
        self.selectionSize = selectionSize
        self.topPadding = topPadding
        self.onInteraction = onInteraction
        self.onSetSelectionColorLabel = onSetSelectionColorLabel
        self.header = { EmptyView() }
        self.footer = { EmptyView() }
    }

    init(
        model: LibraryProjectModel,
        item: Asset?,
        selectedItems: [Asset] = [],
        selectionCount: Int,
        selectionSize: Int64 = 0,
        topPadding: CGFloat = 0,
        headerTrailingInset: CGFloat = FootHousing.cornerPairWidth,
        onInteraction: @escaping () -> Void = {},
        onSetSelectionColorLabel: ((ColorLabel?) -> Void)? = nil,
        @ViewBuilder header: @escaping () -> Header,
        @ViewBuilder footer: @escaping () -> Footer
    ) {
        self.model = model
        self.item = item
        self.selectedItems = selectedItems
        self.selectionCount = selectionCount
        self.selectionSize = selectionSize
        self.topPadding = topPadding
        self.headerTrailingInset = headerTrailingInset
        self.onInteraction = onInteraction
        self.onSetSelectionColorLabel = onSetSelectionColorLabel
        self.header = header
        self.footer = footer
    }

    @Environment(DevelopModel.self) private var develop

    var body: some View {
        // A plain stack, not `.safeAreaInset`: an inset changes the column's
        // safe area, and in the inspector column (a split-view item under a
        // title bar the viewer shows and hides) that kept AppKit re-deriving
        // the hosting view's constraints until it threw (crash 2026-10-11,
        // toggling the panel in the viewer).
        VStack(spacing: 0) {
            if hasHeader {
                // The header row rides the viewer's corner band: `topPadding`
                // from the top — the corner pair's own 12 — so the 28-tall
                // row sits on the band's 26-point centre line, and everything
                // beyond the row is left to the pair at the trailing edge.
                // Leading-aligned on the faces' own 16-point inset, so the
                // row's first fact stands over the filename below it; centred
                // in its span, it floated between the edge and the pair and
                // lined up with nothing (the user's review, 2026-10-14).
                header()
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.top, topPadding)
                    .padding(.leading, FootHousing.faceInset)
                    .padding(.trailing, headerTrailingInset)
                // The band's rule underlines the row and stops where the pair
                // begins: run full width, it cut under the corner buttons and
                // made the pair read as sitting on a toolbar strip of its own.
                Divider()
                    .padding(.leading, FootHousing.faceInset)
                    .padding(.trailing, headerTrailingInset)
            }
            Group {
                switch develop.inspectorMode {
                case .info:
                    MetadataInspectorView(
                        model: model,
                        item: item,
                        selectedItems: selectedItems,
                        selectionCount: selectionCount,
                        selectionSize: selectionSize,
                        topPadding: hasHeader ? 0 : topPadding,
                        bottomPadding: faceBottomPadding,
                        showsRating: !hasHeader,
                        onInteraction: onInteraction,
                        onSetSelectionColorLabel: onSetSelectionColorLabel
                    )
                case .edit:
                    EditPanel(item: item, selectionCount: selectionCount, onInteraction: onInteraction,
                              provider: model.provider, bottomPadding: faceBottomPadding)
                        .padding(.top, hasHeader ? 0 : topPadding)
                }
            }
            // One breath between the band and the faces' first row — the
            // Edit tab bar, the Info header — without it the hairline sat
            // on the content (the user's screenshot, 2026-10-14).
            .padding(.top, hasHeader ? 8 : 0)
            .frame(maxHeight: .infinity)
            // The foot floats over the faces — `.overlay`, not a final stack
            // slot and not `.safeAreaInset` (the comment above the head of
            // this body is why not the latter). In the slot it had, it sat on
            // a band of bare panel material of its own and read as a section
            // the pill was lying on; a pill floats, and the faces' scroll
            // content pays for it with `FootHousing.facePadding`, so the last
            // control scrolls out from under it rather than catching on it.
            .overlay(alignment: .bottom) {
                // One container for the foot: a clip's transport capsule and
                // the mode pill sit 8 apart and rendered as separate glass
                // that cannot sample each other, and Apple's guidance is to
                // group nearby glass in a container. The spacing is the blend
                // distance, not layout, so it is 0 — the two stay separate
                // capsules with `FootHousing`'s heights, the 8-point stack gap
                // and the 10-point bottom margin untouched, and only share the
                // container's one sampling pass.
                GlassEffectContainer(spacing: 0) {
                    VStack(spacing: FootHousing.stackSpacing) {
                        footer()
                        HStack(spacing: FootHousing.stackSpacing) {
                            ModePill(
                                selection: Binding(get: { develop.inspectorMode }, set: { develop.inspectorMode = $0 }),
                                title: \.title,
                                systemImage: \.systemImage
                            )
                            // Easy | Advanced, on the Edit face only. Its
                            // place is kept on the Info face too, so the
                            // Info/Edit pill never moves under the pointer
                            // that just switched it: centred as a pair, a
                            // click on Edit would land the next one on Easy.
                            ModePill(
                                selection: Binding(get: { develop.editMode }, set: { develop.editMode = $0 }),
                                title: \.title,
                                systemImage: \.systemImage,
                                help: \.help
                            )
                            // The layouts' editing, from the switch between them.
                            .contextMenu {
                                Toggle("Customize Controls", isOn: Binding(
                                    get: { develop.isCustomizingControls },
                                    set: { develop.isCustomizingControls = $0 }))
                                Button("Reset to Default Controls") { develop.resetControlsToDefault() }
                                    .disabled(!develop.hasCustomControls)
                            }
                            .hiddenUnless(develop.inspectorMode == .edit)
                        }
                    }
                    .padding(.bottom, FootHousing.bottomMargin)
                }
            }
        }
    }

    /// What the faces' scroll content leaves clear under its last row, for
    /// the floating foot that now lies over them.
    var faceBottomPadding: CGFloat {
        FootHousing.facePadding(isClip: item?.kind == .video)
    }

    /// Whether a header is mounted: the faces' top clearance belongs to it
    /// then, and both faces drop the padding they hold for the header-less
    /// panel (the grid's).
    private var hasHeader: Bool {
        Header.self != EmptyView.self
    }
}

private extension View {
    /// Kept in the layout either way; drawn, hit and read only when shown.
    @ViewBuilder
    func hiddenUnless(_ shown: Bool) -> some View {
        if shown {
            self
        } else {
            hidden().accessibilityHidden(true)
        }
    }
}

/// The floating foot's heights, measured once and shared by the stack that
/// draws them and the faces that make room for them. The mode pill is its
/// 26-high segments in a 3-point glass inset; the transport capsule is the
/// same measure — its 26-high row in 3 points of glass — so the two read as
/// one pair; a clip's capsule rides the mode switch 8 points above it; the
/// foot keeps 10 from the column's foot.
enum FootHousing {
    static let modePillHeight: CGFloat = 26 + 3 + 3
    static let transportRowHeight: CGFloat = 26
    static let transportHeight: CGFloat = transportRowHeight + 3 + 3
    static let stackSpacing: CGFloat = 8
    static let bottomMargin: CGFloat = 10

    /// The faces' scroll-content padding: a clip's full stack, 82; a still's
    /// pill alone, 42.
    static func facePadding(isClip: Bool) -> CGFloat {
        (isClip ? transportHeight + stackSpacing : 0) + modePillHeight + bottomMargin
    }

    /// The viewer's corner pair, which the panel home's header row shares its
    /// band with: two 32-wide ChromeButtons (a 26×22 glyph in a 3-point glass
    /// inset) 8 apart, 6 in from the column's edge (matching the grid's
    /// `WindowChromeController` button centre). The pair never moves, so the
    /// row's trailing simply ends where the pair begins.
    static let cornerPairWidth: CGFloat = 6 + 32 + 8 + 32

    /// Clearance for `WindowChromeController`'s single 28 pt inspector toggle
    /// (8 pt from the trailing edge + 8 pt breathing room) in the library
    /// window's inspector column.
    static let windowChromeButtonWidth: CGFloat = 8 + 28 + 8

    /// The faces' horizontal inset (`MetadataInspectorView`'s 16), which the
    /// header row and its rule share so the band lines up with the column.
    static let faceInset: CGFloat = 16
}

/// One section header for both faces of the panel.
///
/// Info and Edit grew their own idioms — an uppercase caption here, a
/// headline beside a caption-weight chevron there — and the same column
/// spoke twice. This is the one definition: the same chevron (glyph, size,
/// rotation) wherever a section folds, the title `.subheadline.weight(.semibold)`
/// in the face's Title Case, and a reserved slot for the modified dot so a
/// title sits at the same offset whether or not the face that shows the dot
/// is mounted. The rhythm above a header stays each face's own section
/// separation; header to content is the caller's spacing, 6 in both faces.
struct PanelSectionHeader<Trailing: View>: View {
    let title: Text
    /// The fold state; nil for a section that never folds.
    var isExpanded: Bool? = nil
    var isModified = false
    var onToggle: (() -> Void)? = nil
    var trailing: Trailing

    init(
        title: Text,
        isExpanded: Bool? = nil,
        isModified: Bool = false,
        onToggle: (() -> Void)? = nil
    ) where Trailing == EmptyView {
        self.title = title
        self.isExpanded = isExpanded
        self.isModified = isModified
        self.onToggle = onToggle
        self.trailing = EmptyView()
    }

    init(
        title: Text,
        isExpanded: Bool? = nil,
        isModified: Bool = false,
        onToggle: (() -> Void)? = nil,
        @ViewBuilder trailing: () -> Trailing
    ) {
        self.title = title
        self.isExpanded = isExpanded
        self.isModified = isModified
        self.onToggle = onToggle
        self.trailing = trailing()
    }

    var body: some View {
        HStack(spacing: 6) {
            if let onToggle {
                // The fold target is the whole header row, not just the
                // caption: the button's label stretches across the free width
                // — the Spacer's role — and the content shape makes every
                // point of it clickable. `trailing` stays outside the button:
                // in the Edit face it holds the reset, which must not fold.
                Button(action: onToggle) {
                    titleRow
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityValue(Text(isExpanded == false ? "Collapsed" : "Expanded"))
            } else {
                titleRow
                Spacer(minLength: 4)
            }
            Spacer(minLength: 4)
            trailing
        }
    }

    private var titleRow: some View {
        HStack(spacing: 5) {
            if let isExpanded {
                Image(systemName: "chevron.right")
                    .font(.system(size: 10, weight: .semibold))
                    .rotationEffect(.degrees(isExpanded ? 90 : 0))
                    .foregroundStyle(.secondary)
                    // The button's value says Collapsed / Expanded.
                    .accessibilityHidden(true)
            }
            title
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(.primary)
            // The dot's slot is reserved in both faces, so a title never
            // shifts when a modification appears or is reset away.
            Circle()
                .fill(.tint)
                .frame(width: 5, height: 5)
                .opacity(isModified ? 1 : 0)
        }
        .contentShape(Rectangle())
    }
}

/// One hint style for the panel: an optional glyph over a sentence of
/// explanation, secondary and centred, one padding. What "nothing selected",
/// "not this tool kind" and "choose a layer first" look like anywhere in the
/// inspector — instead of six ad-hoc block styles. A whole face's placeholder
/// keeps a larger glyph via `icon`.
struct PanelHint: View {
    var systemImage: String? = nil
    /// e.g. `.largeTitle` for the whole-face placeholder; modest by default.
    var icon: Font = .title2
    let text: Text

    var body: some View {
        VStack(spacing: 8) {
            if let systemImage {
                Image(systemName: systemImage)
                    .font(icon)
                    .foregroundStyle(.tertiary)
                    .accessibilityHidden(true)
            }
            text
                .font(.callout)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
        }
        .frame(maxWidth: .infinity)
        .padding(14)
    }
}
