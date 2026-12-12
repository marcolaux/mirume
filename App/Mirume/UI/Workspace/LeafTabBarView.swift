import MirumeDB
import MirumeDevelop
import SwiftUI

/// One pane's tab strip (docs/TABS-AND-SPLITS-PLAN.md §4.1).
///
/// One strip per pane, so it works with one pane now and with split panes
/// later: everything it does names its own `leaf`.
struct LeafTabBarView: View {
    let leaf: TabGroup
    let workspace: WorkspaceController
    /// The focused pane's strip carries the accent; the others step back.
    let isActiveLeaf: Bool
    /// Clearance for top-left window chrome when the sidebar is collapsed.
    var leadingChromeInset: CGFloat = 0
    /// Clearance for the top-right inspector toggle when collapsed.
    var trailingChromeInset: CGFloat = 0
    /// True while this strip sits on the window's top edge, so empty space
    /// drags/zooms the window like a native titlebar.
    var allowsWindowDrag: Bool = false

    /// The strip with its hairline.
    static let height: CGFloat = 29
    private static let minTabWidth: CGFloat = 100
    private static let maxTabWidth: CGFloat = 200
    private static let spacing: CGFloat = 2

    /// Outer bar width, measured on the full-width `VStack` so child sizing
    /// never collapses the measurement to zero.
    @State private var barWidth: CGFloat = 0

    /// Inner row width available to the tab strip and trailing action buttons.
    private var rowWidth: CGFloat {
        max(barWidth - leadingChromeInset - trailingChromeInset - 12, 0)
    }

    /// With one pane there is nothing to tell apart, so the hairline stays
    /// neutral; with several, the focused one's is tinted (§4.2).
    private var marksFocus: Bool {
        isActiveLeaf && workspace.tree.leafCount > 1
    }

    private var overflows: Bool {
        let count = CGFloat(leaf.tabIDs.count)
        let minNeeded = count * Self.minTabWidth + Self.spacing * max(count - 1, 0)
        return minNeeded > max(rowWidth - 26, 0) + 0.5
    }

    private var stripWidth: CGFloat {
        max(rowWidth - (overflows ? 52 : 26), 0)
    }

    private var tabWidth: CGFloat {
        let count = CGFloat(max(leaf.tabIDs.count, 1))
        let share = (stripWidth - Self.spacing * (count - 1)) / count
        return min(max(share.rounded(.down), Self.minTabWidth), Self.maxTabWidth)
    }

    private var usedStripWidth: CGFloat {
        let count = CGFloat(leaf.tabIDs.count)
        let needed = count * tabWidth + Self.spacing * max(count - 1, 0)
        return min(needed, stripWidth)
    }

    /// The words the formatter supplies itself, in the app's language.
    static var labels: TabTitleFormatter.Labels {
        TabTitleFormatter.Labels(
            allMedia: String(localized: "All Media"),
            unknownCamera: String(localized: "Unknown Camera"),
            missingFiles: String(localized: "Missing Files"),
            localBin: String(localized: "Bin"),
            immichBin: String(localized: "Immich Bin"),
            unrated: String(localized: "Unrated"),
            rejected: String(localized: "Rejected")
        )
    }

    var body: some View {
        let presentations = workspace.tabTitlePresentations(labels: Self.labels)
        VStack(spacing: 0) {
            HStack(spacing: 4) {
                strip(presentations)
                    .frame(width: overflows ? stripWidth : usedStripWidth)
                if overflows {
                    overflowMenu(presentations)
                }
                newTabButton
                if !overflows {
                    if allowsWindowDrag {
                        WindowDragArea()
                            .frame(maxWidth: .infinity, maxHeight: .infinity)
                    } else {
                        Spacer(minLength: 0)
                    }
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.leading, leadingChromeInset + 6)
            .padding(.trailing, trailingChromeInset + 6)
            .frame(height: Self.height - 1)
            .background {
                if allowsWindowDrag {
                    WindowDragArea()
                }
            }
            hairline
        }
        .frame(maxWidth: .infinity)
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width in
            if abs(width - barWidth) >= 0.5 { barWidth = width }
        }
        // The pills report their frames in this space, the strip's own, for
        // the drop controller's insertion slots (`TabStripGeometry`).
        .coordinateSpace(.named(TabStripGeometry.coordinateSpace))
        // Kept inside its own bounds: a shape-style background otherwise
        // reaches up under the title bar, where it would stop the window
        // being dragged.
        .background(.bar, ignoresSafeAreaEdges: [])
        .accessibilityElement(children: .contain)
        // With several panes, VoiceOver hears which strip has the keys: the
        // spoken form of the tinted hairline.
        .accessibilityLabel(marksFocus ? Text("Active Pane Tabs") : Text("Tabs"))
    }

    /// A tinted rule, not a border round the pane: nothing coloured sits
    /// next to the photos being judged.
    @ViewBuilder
    private var hairline: some View {
        if marksFocus {
            Rectangle()
                .fill(Color.accentColor.opacity(0.45))
                .frame(height: 1)
        } else {
            Divider()
        }
    }

    private func strip(_ presentations: [TabID: TabTitlePresentation]) -> some View {
        ScrollViewReader { scroller in
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: Self.spacing) {
                    ForEach(leaf.tabIDs, id: \.self) { id in
                        if let presentation = presentations[id] {
                            tabPill(id, presentation)
                        }
                    }
                }
            }
            .onChange(of: leaf.activeTabID) { _, id in scroller.scrollTo(id) }
            .onAppear { scroller.scrollTo(leaf.activeTabID) }
        }
    }

    private func tabPill(_ id: TabID, _ presentation: TabTitlePresentation) -> some View {
        TabPill(
            presentation: presentation,
            isSelected: id == leaf.activeTabID,
            isActiveLeaf: isActiveLeaf,
            width: tabWidth,
            spokenState: spokenState(of: id, presentation),
            isLinked: workspace.isLinked(id),
            select: { workspace.activateTab(id) },
            close: { workspace.closeTab(id) }
        )
        .id(id)
        // An AppKit drag, so a tab can go to another pane, another window or
        // a window of its own (§4.4). It takes no clicks: select, close,
        // middle-click and the menu work beneath it.
        .overlay {
            TabDragInitiator(tabID: id, title: presentation.title, systemImage: presentation.systemImage)
        }
        .onGeometryChange(for: CGRect.self) { proxy in
            proxy.frame(in: .named(TabStripGeometry.coordinateSpace))
        } action: { [leafID = leaf.id] frame in
            TabStripGeometry.shared.setFrame(frame, of: id, in: leafID)
        }
        .contextMenu { menu(for: id) }
    }

    /// What the pill's dot, badge and filter glyph say, for VoiceOver. A
    /// star badge is put in words, so it is not read as "black star".
    private func spokenState(of id: TabID, _ presentation: TabTitlePresentation) -> String {
        var parts: [String] = []
        if workspace.isLinked(id) { parts.append(String(localized: "Linked")) }
        if presentation.isEdited { parts.append(String(localized: "Edited")) }
        if presentation.hasActiveFilter {
            parts.append(String(localized: "Filtered"))
            if let badge = presentation.filterBadge {
                if case .atLeast(let stars) = workspace.tab(id)?.filter.rating {
                    parts.append(String(localized: "\(stars) stars and up"))
                } else {
                    parts.append(badge)
                }
            }
        }
        return parts.joined(separator: ", ")
    }

    @ViewBuilder
    private func menu(for id: TabID) -> some View {
        Button("New Tab") { workspace.openNewTab(in: leaf.id, after: id) }
        Button("Duplicate Tab") { workspace.duplicateTab(id, in: leaf.id) }
        Divider()
        Button("Split Right") { split(id, .right) }
        Button("Split Down") { split(id, .bottom) }
        Button("Move Tab to New Window") { moveToNewWindow(id) }
        Divider()
        Button("Close Tab") { workspace.closeTab(id) }
        Button("Close Other Tabs") { workspace.closeOtherTabs(keeping: id) }
            .disabled(leaf.tabIDs.count <= 1)
        Button("Close Tabs to the Right") { workspace.closeTabsToRight(of: id) }
            .disabled(leaf.tabIDs.last == id)
    }

    /// A copy of this tab in a new pane beside this one.
    private func split(_ id: TabID, _ direction: SplitDirection) {
        guard let tab = workspace.tab(id) else { return }
        workspace.openInSplit(config: tab.snapshotConfig(), targetLeafID: leaf.id, direction: direction)
    }

    /// A new window starting where this tab is, and the tab gone from here.
    /// The window's only tab is kept: closing it would close the window the
    /// user is moving it out of.
    private func moveToNewWindow(_ id: TabID) {
        guard let tab = workspace.tab(id), let open = workspace.project.onOpenWindow else { return }
        open(tab.snapshotConfig())
        if workspace.tree.tabCount > 1 {
            workspace.closeTab(id)
        }
    }

    private func overflowMenu(_ presentations: [TabID: TabTitlePresentation]) -> some View {
        Menu {
            ForEach(leaf.tabIDs, id: \.self) { id in
                if let presentation = presentations[id] {
                    Toggle(isOn: Binding(get: { id == leaf.activeTabID }, set: { _ in workspace.activateTab(id) })) {
                        Label(presentation.title, systemImage: presentation.systemImage)
                    }
                }
            }
        } label: {
            Image(systemName: "chevron.down")
                .frame(width: 22, height: 22)
                .contentShape(.rect)
        }
        .menuStyle(.button)
        .buttonStyle(.borderless)
        .menuIndicator(.hidden)
        .fixedSize()
        .help("Show All Tabs")
        .accessibilityLabel(Text("Show All Tabs"))
    }

    private var newTabButton: some View {
        Button {
            // Read at the click: `⌥` makes the new tab a copy of this one.
            if NSEvent.modifierFlags.contains(.option) {
                workspace.duplicateTab(leaf.activeTabID, in: leaf.id)
            } else {
                workspace.openNewTab(in: leaf.id)
            }
        } label: {
            Image(systemName: "plus")
                .frame(width: 22, height: 22)
                .contentShape(.rect)
        }
        .buttonStyle(.borderless)
        .help("New Tab (⌥-click to duplicate)")
        .accessibilityLabel(Text("New Tab"))
    }
}

private struct TabPill: View {
    let presentation: TabTitlePresentation
    let isSelected: Bool
    let isActiveLeaf: Bool
    let width: CGFloat
    let spokenState: String
    /// One end of a linked grid and full view: the chain replaces the
    /// tab's icon, so the pair reads as one after the viewer's chrome fades.
    var isLinked = false
    let select: () -> Void
    let close: () -> Void

    @State private var isHovered = false

    /// On hover, and on the selected tab while there is room beside its title.
    private var showsClose: Bool {
        isHovered || (isSelected && width >= 130)
    }

    var body: some View {
        HStack(spacing: 5) {
            Image(systemName: isLinked ? "link" : presentation.systemImage)
                .font(.system(size: 12, weight: isLinked ? .semibold : .regular))
                .foregroundStyle(isLinked ? AnyShapeStyle(.tint) : AnyShapeStyle(.foreground))
            Text(presentation.title)
                .font(.system(size: 11, weight: isSelected ? .medium : .regular))
                .lineLimit(1)
                .truncationMode(.middle)
            if presentation.isEdited {
                Circle()
                    .fill(Color.accentColor)
                    .frame(width: 5, height: 5)
            }
            if let badge = presentation.filterBadge {
                Text(badge)
                    .font(.system(size: 10, weight: .medium))
                    .padding(.horizontal, 4)
                    .background(.quaternary, in: .capsule)
                    .lineLimit(1)
                    .fixedSize()
            } else if presentation.hasActiveFilter {
                Image(systemName: "line.3.horizontal.decrease.circle.fill")
                    .font(.system(size: 10))
            }
        }
        .foregroundStyle(isSelected && isActiveLeaf ? .primary : .secondary)
        .padding(.horizontal, 20)
        .frame(width: width, height: 22)
        .background(
            fill,
            in: .rect(cornerRadius: 6)
        )
        .overlay(alignment: .bottom) {
            if isSelected, isActiveLeaf {
                Capsule()
                    .fill(Color.accentColor)
                    .frame(height: 2)
                    .padding(.horizontal, 8)
            }
        }
        .overlay(alignment: .leading) {
            if showsClose {
                Button(action: close) {
                    Image(systemName: "xmark")
                        .font(.system(size: 8, weight: .bold))
                        .frame(width: 16, height: 16)
                        .contentShape(.rect)
                }
                .buttonStyle(.borderless)
                .padding(.leading, 3)
                .help("Close Tab")
                .accessibilityLabel(Text("Close Tab"))
            }
        }
        .contentShape(.rect)
        .onTapGesture(perform: select)
        .overlay { MiddleClickCatcher(action: close) }
        .onHover { isHovered = $0 }
        // One element per tab: its title, with the marks as its value. The
        // close button inside it is the "Close Tab" action.
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(verbatim: presentation.title))
        .accessibilityValue(Text(verbatim: spokenState))
        .accessibilityAddTraits(isSelected ? [.isButton, .isSelected] : .isButton)
        .accessibilityAction(.default, select)
        .accessibilityAction(named: Text("Close Tab"), close)
        .help(presentation.tooltip)
    }

    private var fill: AnyShapeStyle {
        if isSelected {
            // Muted in a pane without focus.
            return isActiveLeaf ? AnyShapeStyle(.quaternary) : AnyShapeStyle(.quinary)
        }
        if isHovered { return AnyShapeStyle(.quinary) }
        return AnyShapeStyle(.clear)
    }
}
