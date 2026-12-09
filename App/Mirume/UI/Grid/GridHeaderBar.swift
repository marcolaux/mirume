import AppKit
import MirumeCore
import MirumeDB
import MirumeDevelop
import SwiftUI

/// Per-grid responsive header toolbar, mounted only over grid views (never over
/// viewer panes) so sibling viewer splits utilize the full vertical height.
///
/// Adapts progressively to the pane's width via `GridToolbarLayout`:
/// - Wide: Rating, Type, Tags, Sort, Thumbnail Size slider, optional item count,
///   and inline Filename search field.
/// - Medium: Search, then Thumbnail Size collapse into popover buttons.
/// - Narrow: Rating/Type/Tags merge into a single Filter popover; at ultra-narrow
///   widths Sort and Size join that popover too, leaving just two compact buttons.
struct GridHeaderBar: View {
    let tab: WorkspaceTabModel
    let workspace: WorkspaceController
    /// Leading window-chrome clearance when this bar sits at the window's top
    /// edge (`showsTabStrip == false`) and the sidebar is collapsed.
    var leadingChromeInset: CGFloat = 0
    /// Trailing window-chrome clearance when this bar sits at the window's top
    /// edge (`showsTabStrip == false`) and the inspector is collapsed.
    var trailingChromeInset: CGFloat = 0
    /// True while this bar occupies the window's top edge, so empty space
    /// acts as a native titlebar drag/zoom region.
    var allowsWindowDrag: Bool = false

    /// Compact single-row bar height including its 1 pt bottom hairline.
    static let height: CGFloat = 34

    @State private var barWidth: CGFloat = 0
    @State private var showsFilterPopover = false
    @State private var showsSizePopover = false
    @State private var showsSearchPopover = false

    /// Local search buffer: kept separate from `tab.filter.filenameSearch` so
    /// trailing spaces survive mid-typing and every keystroke debounces cleanly.
    @State private var searchText = ""
    @State private var searchDebounce: Task<Void, Never>?
    @State private var lastBoundTabID: TabID?
    @FocusState private var isInlineSearchFocused: Bool
    @FocusState private var isPopoverSearchFocused: Bool

    private var layout: GridToolbarLayout {
        GridToolbarLayout.resolve(
            paneWidth: barWidth,
            leadingInset: leadingChromeInset,
            trailingInset: trailingChromeInset
        )
    }

    private var hasRatingFilter: Bool { tab.filter.rating != .any }
    private var hasKindsFilter: Bool { tab.filter.kinds != Set(FilterBarRules.filterableKinds) }
    private var hasTagsFilter: Bool { tab.filter.tags != nil }
    private var hasColorLabelFilter: Bool { tab.filter.colorLabels != nil }
    private var hasSearchFilter: Bool {
        guard let search = tab.filter.filenameSearch else { return false }
        return !search.isEmpty
    }

    private var activeFilterGroupCount: Int {
        (hasRatingFilter ? 1 : 0) + (hasKindsFilter ? 1 : 0) + (hasTagsFilter ? 1 : 0) + (hasColorLabelFilter ? 1 : 0)
    }

    var body: some View {
        let currentLayout = layout
        VStack(spacing: 0) {
            HStack(spacing: 4) {
                if currentLayout.showsSeparateFilterMenus {
                    ratingMenu
                    typeMenu
                    tagsMenu
                } else {
                    combinedFilterButton(includesSortAndSize: !currentLayout.showsSeparateSortMenu)
                }

                if currentLayout.showsSeparateSortMenu {
                    sortMenu
                }

                if currentLayout.showsInlineThumbnailSize {
                    inlineSizeSlider
                        .padding(.leading, 6)
                }

                if allowsWindowDrag {
                    WindowDragArea()
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    Spacer(minLength: 4)
                }

                if currentLayout.showsItemCount {
                    Group {
                        if tab.selection.count > 1 {
                            Text("\(tab.selection.count) of \(tab.items.count) selected")
                                .foregroundStyle(.primary)
                        } else {
                            Text("\(tab.items.count) items")
                                .foregroundStyle(.secondary)
                        }
                    }
                    .font(.caption)
                    .monospacedDigit()
                    .lineLimit(1)
                    .fixedSize()
                    .padding(.trailing, 4)
                } else if tab.selection.count > 1, currentLayout.tier <= .compactSizeAndSearch {
                    Text("\(tab.selection.count) selected")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .monospacedDigit()
                        .lineLimit(1)
                        .fixedSize()
                        .padding(.trailing, 4)
                }

                if currentLayout.showsSeparateSizePopover {
                    sizePopoverButton
                }

                if currentLayout.showsInlineSearch {
                    inlineSearchField
                } else {
                    searchPopoverButton
                }
            }
            .padding(.leading, leadingChromeInset + 10)
            .padding(.trailing, trailingChromeInset + 10)
            .frame(height: Self.height - 1)
            .background {
                if allowsWindowDrag {
                    WindowDragArea()
                }
            }
            Divider()
        }
        .background(.bar, ignoresSafeAreaEdges: [])
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width in
            if abs(width - barWidth) >= 0.5 { barWidth = width }
        }
        .onAppear {
            lastBoundTabID = tab.id
            searchText = tab.filter.filenameSearch ?? ""
        }
        .onChange(of: tab.id) { oldID, newID in
            if searchDebounce != nil {
                searchDebounce?.cancel()
                searchDebounce = nil
                if let outgoing = workspace.tab(oldID) {
                    applySearch(to: outgoing)
                }
            }
            lastBoundTabID = newID
            searchText = tab.filter.filenameSearch ?? ""
            showsSearchPopover = false
            showsFilterPopover = false
            showsSizePopover = false
        }
        .onChange(of: tab.filter.filenameSearch) { _, stored in
            let next = stored ?? ""
            if next != searchText.trimmingCharacters(in: .whitespaces) {
                searchText = next
            }
        }
        .onChange(of: tab.filenameSearchRequestID) { _, _ in
            focusFilenameSearch()
        }
        .onChange(of: isInlineSearchFocused) { _, focused in
            syncEditingText()
        }
        .onChange(of: isPopoverSearchFocused) { _, focused in
            syncEditingText()
        }
        .onChange(of: currentLayout.showsInlineSearch) { _, isInline in
            if isInline, showsSearchPopover {
                showsSearchPopover = false
                DispatchQueue.main.async { isInlineSearchFocused = true }
            }
        }
        .onDisappear {
            searchDebounce?.cancel()
            searchDebounce = nil
            if isInlineSearchFocused || isPopoverSearchFocused {
                tab.project.isEditingText = false
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(Text("Grid Controls"))
    }

    // MARK: - Filter & Sort Menus

    private var ratingMenu: some View {
        Menu {
            ratingMenuItems
            Divider()
            Menu("Color Label") {
                colorLabelMenuItems
            }
        } label: {
            barIcon(
                systemImage: (hasRatingFilter || hasColorLabelFilter) ? "star.fill" : "star",
                isActive: hasRatingFilter || hasColorLabelFilter
            )
        }
        .menuStyle(.button)
        .buttonStyle(.borderless)
        .menuIndicator(.hidden)
        .fixedSize()
        .help("Filter by rating or color label")
        .accessibilityLabel(Text("Rating"))
    }

    private var typeMenu: some View {
        Menu {
            typeMenuItems
        } label: {
            barIcon(
                systemImage: hasKindsFilter ? "photo.on.rectangle.fill" : "photo.on.rectangle",
                isActive: hasKindsFilter
            )
        }
        .menuStyle(.button)
        .buttonStyle(.borderless)
        .menuIndicator(.hidden)
        .fixedSize()
        .help("Filter by media type")
        .accessibilityLabel(Text("Type"))
    }

    private var tagsMenu: some View {
        Menu {
            tagsMenuItems
        } label: {
            barIcon(
                systemImage: hasTagsFilter ? "tag.fill" : "tag",
                isActive: hasTagsFilter
            )
        }
        .menuStyle(.button)
        .buttonStyle(.borderless)
        .menuIndicator(.hidden)
        .fixedSize()
        .help("Filter by tags — shows items with any of the selected tags")
        .accessibilityLabel(Text("Tags"))
    }

    private var sortMenu: some View {
        Menu {
            sortMenuItems
        } label: {
            barIcon(systemImage: "arrow.up.arrow.down", isActive: false)
        }
        .menuStyle(.button)
        .buttonStyle(.borderless)
        .menuIndicator(.hidden)
        .fixedSize()
        .help("Sort order")
        .accessibilityLabel(Text("Sort By"))
    }

    @ViewBuilder
    private var colorLabelMenuItems: some View {
        ForEach(ColorLabel.allCases, id: \.self) { label in
            Toggle(
                label.localizedName,
                isOn: Binding(
                    get: { tab.filter.colorLabels?.contains(label) == true },
                    set: { FilterBarRules.setColorLabel(label, isOn: $0, in: tab) }
                )
            )
        }
        if tab.filter.colorLabels != nil {
            Divider()
            Button("Any Color Label") {
                var filter = tab.filter
                filter.colorLabels = nil
                tab.setFilter(filter)
            }
        }
    }

    @ViewBuilder
    private var ratingMenuItems: some View {
        let choices = FilterBarRules.ratingChoices
        ForEach(Array(choices.enumerated()), id: \.offset) { _, choice in
            if choice.dividerBefore { Divider() }
            Toggle(
                choice.title,
                isOn: Binding(
                    get: { tab.filter.rating == choice.value },
                    set: { _ in FilterBarRules.setRating(choice.value, in: tab) }
                )
            )
        }
    }

    @ViewBuilder
    private var typeMenuItems: some View {
        ForEach(FilterBarRules.filterableKinds, id: \.self) { kind in
            Toggle(
                FilterBarRules.label(for: kind),
                isOn: Binding(
                    get: { tab.filter.kinds.contains(kind) },
                    set: { FilterBarRules.setKind(kind, isOn: $0, in: tab) }
                )
            )
        }
    }

    @ViewBuilder
    private var tagsMenuItems: some View {
        if tab.project.allTags.isEmpty {
            Text("No tags yet")
        } else {
            ForEach(tab.project.allTags, id: \.id) { tag in
                Toggle(
                    FilterBarRules.tagTitle(tag, count: tab.tagCounts[tag] ?? 0),
                    isOn: Binding(
                        get: { tab.filter.tags?.contains(tag.id) == true },
                        set: { FilterBarRules.setTag(tag, isOn: $0, in: tab) }
                    )
                )
            }
        }
    }

    @ViewBuilder
    private var sortMenuItems: some View {
        let choices = FilterBarRules.sortChoices
        ForEach(Array(choices.enumerated()), id: \.offset) { _, choice in
            Toggle(
                choice.title,
                isOn: Binding(
                    get: { tab.sort == choice.value },
                    set: { _ in FilterBarRules.setSort(choice.value, in: tab) }
                )
            )
        }
    }

    // MARK: - Combined Filter / View Popover (Narrow Panes)

    private func combinedFilterButton(includesSortAndSize: Bool) -> some View {
        let isFiltered = activeFilterGroupCount > 0
        let symbol = includesSortAndSize
            ? (isFiltered ? "line.3.horizontal.decrease.circle.fill" : "slider.horizontal.3")
            : (isFiltered ? "line.3.horizontal.decrease.circle.fill" : "line.3.horizontal.decrease.circle")
        return Button {
            showsFilterPopover.toggle()
        } label: {
            HStack(spacing: 3) {
                Image(systemName: symbol)
                    .font(.system(size: 13))
                if activeFilterGroupCount > 0 {
                    Text("\(activeFilterGroupCount)")
                        .font(.system(size: 10, weight: .semibold))
                        .monospacedDigit()
                }
            }
            .foregroundStyle(isFiltered ? AnyShapeStyle(.tint) : AnyShapeStyle(.secondary))
            .padding(.horizontal, 6)
            .frame(height: 24)
            .contentShape(.rect)
        }
        .buttonStyle(.borderless)
        .help(includesSortAndSize ? Text("Filter & View") : Text("Filters"))
        .accessibilityLabel(includesSortAndSize ? Text("Filter & View") : Text("Filters"))
        .popover(isPresented: $showsFilterPopover, arrowEdge: .bottom) {
            filterPopoverContent(includesSortAndSize: includesSortAndSize)
        }
    }

    private func filterPopoverContent(includesSortAndSize: Bool) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            // Rating
            VStack(alignment: .leading, spacing: 4) {
                Text("Rating")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                Picker("Rating", selection: Binding(
                    get: { tab.filter.rating },
                    set: { FilterBarRules.setRating($0, in: tab) }
                )) {
                    ForEach(Array(FilterBarRules.ratingChoices.enumerated()), id: \.offset) { _, choice in
                        if choice.dividerBefore { Divider() }
                        Text(choice.title).tag(choice.value)
                    }
                }
                .labelsHidden()
                .pickerStyle(.menu)
                .frame(maxWidth: .infinity, alignment: .leading)
            }

            // Color Label
            VStack(alignment: .leading, spacing: 6) {
                Text("Color Label")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                HStack(spacing: 6) {
                    ForEach(ColorLabel.allCases, id: \.self) { label in
                        let isOn = tab.filter.colorLabels?.contains(label) == true
                        Button {
                            FilterBarRules.setColorLabel(label, isOn: !isOn, in: tab)
                        } label: {
                            Circle()
                                .fill(label.swiftUIColor)
                                .frame(width: 14, height: 14)
                                .overlay {
                                    if isOn {
                                        Circle()
                                            .strokeBorder(.white, lineWidth: 2)
                                            .padding(-2)
                                    }
                                }
                                .padding(3)
                        }
                        .buttonStyle(.plain)
                        .help(label.localizedName)
                        .accessibilityLabel(Text(label.localizedName))
                    }
                }
            }

            // Type
            VStack(alignment: .leading, spacing: 6) {
                Text("Type")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                HStack(spacing: 6) {
                    ForEach(FilterBarRules.filterableKinds, id: \.self) { kind in
                        let isOn = tab.filter.kinds.contains(kind)
                        Button {
                            FilterBarRules.setKind(kind, isOn: !isOn, in: tab)
                        } label: {
                            Text(FilterBarRules.label(for: kind))
                                .font(.callout)
                                .padding(.horizontal, 8)
                                .padding(.vertical, 3)
                                .background(
                                    isOn ? AnyShapeStyle(Color.accentColor.opacity(0.2)) : AnyShapeStyle(.quaternary),
                                    in: .capsule
                                )
                                .foregroundStyle(isOn ? Color.accentColor : .secondary)
                        }
                        .buttonStyle(.plain)
                    }
                }
            }

            // Tags
            VStack(alignment: .leading, spacing: 4) {
                Text("Tags")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                if tab.project.allTags.isEmpty {
                    Text("No tags yet")
                        .font(.callout)
                        .foregroundStyle(.tertiary)
                } else {
                    ScrollView {
                        VStack(alignment: .leading, spacing: 4) {
                            ForEach(tab.project.allTags, id: \.id) { tag in
                                Toggle(
                                    FilterBarRules.tagTitle(tag, count: tab.tagCounts[tag] ?? 0),
                                    isOn: Binding(
                                        get: { tab.filter.tags?.contains(tag.id) == true },
                                        set: { FilterBarRules.setTag(tag, isOn: $0, in: tab) }
                                    )
                                )
                                .toggleStyle(.checkbox)
                                .font(.callout)
                            }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .frame(maxHeight: 140)
                }
            }

            if includesSortAndSize {
                Divider()
                VStack(alignment: .leading, spacing: 4) {
                    Text("Sort By")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    Picker("Sort By", selection: Binding(
                        get: { tab.sort },
                        set: { FilterBarRules.setSort($0, in: tab) }
                    )) {
                        ForEach(Array(FilterBarRules.sortChoices.enumerated()), id: \.offset) { _, choice in
                            Text(choice.title).tag(choice.value)
                        }
                    }
                    .labelsHidden()
                    .pickerStyle(.menu)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }

                VStack(alignment: .leading, spacing: 4) {
                    Text("Thumbnail Size")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    thumbnailSizeSliderRow
                }
            }

            if activeFilterGroupCount > 0 {
                Divider()
                HStack {
                    Spacer()
                    Button("Clear Filters") {
                        var filter = tab.filter
                        filter.rating = .any
                        filter.kinds = Set(FilterBarRules.filterableKinds)
                        filter.tags = nil
                        filter.colorLabels = nil
                        tab.setFilter(filter)
                    }
                    .buttonStyle(.link)
                    .font(.callout)
                }
            }
        }
        .padding(14)
        .frame(width: 256)
    }

    // MARK: - Thumbnail Size

    private var inlineSizeSlider: some View {
        Slider(
            value: Binding(get: { tab.gridCellWidth }, set: { tab.gridCellWidth = $0 }),
            in: WorkspaceTabModel.gridCellWidthRange
        )
        .controlSize(.small)
        .frame(width: 104)
        .help("Thumbnail Size")
        .accessibilityLabel(Text("Thumbnail Size"))
    }

    private var sizePopoverButton: some View {
        Button {
            showsSizePopover.toggle()
        } label: {
            barIcon(systemImage: "square.grid.2x2", isActive: false)
        }
        .buttonStyle(.borderless)
        .help("Thumbnail Size")
        .accessibilityLabel(Text("Thumbnail Size"))
        .popover(isPresented: $showsSizePopover, arrowEdge: .bottom) {
            VStack(alignment: .leading, spacing: 8) {
                Text("Thumbnail Size")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                thumbnailSizeSliderRow
            }
            .padding(12)
            .frame(width: 210)
        }
    }

    private var thumbnailSizeSliderRow: some View {
        HStack(spacing: 6) {
            Image(systemName: "photo")
                .font(.system(size: 10))
                .foregroundStyle(.secondary)
            Slider(
                value: Binding(get: { tab.gridCellWidth }, set: { tab.gridCellWidth = $0 }),
                in: WorkspaceTabModel.gridCellWidthRange
            )
            .controlSize(.small)
            Image(systemName: "photo")
                .font(.system(size: 15))
                .foregroundStyle(.secondary)
        }
        .accessibilityLabel(Text("Thumbnail Size"))
    }

    // MARK: - Filename Search

    private var inlineSearchField: some View {
        searchFieldControl(focused: $isInlineSearchFocused)
            .frame(width: 176)
    }

    private var searchPopoverButton: some View {
        Button {
            showsSearchPopover.toggle()
        } label: {
            barIcon(systemImage: "magnifyingglass", isActive: hasSearchFilter)
        }
        .buttonStyle(.borderless)
        .help("Search by filename")
        .accessibilityLabel(Text("Search by filename"))
        .popover(isPresented: $showsSearchPopover, arrowEdge: .bottom) {
            searchFieldControl(focused: $isPopoverSearchFocused)
                .frame(width: 220)
                .padding(10)
                .onAppear {
                    DispatchQueue.main.async { isPopoverSearchFocused = true }
                }
        }
    }

    private func searchFieldControl(focused: FocusState<Bool>.Binding) -> some View {
        HStack(spacing: 5) {
            Image(systemName: "magnifyingglass")
                .font(.system(size: 11))
                .foregroundStyle(.secondary)
                .accessibilityHidden(true)
            TextField("Filename", text: $searchText)
                .textFieldStyle(.plain)
                .font(.callout)
                .focused(focused)
                .accessibilityLabel(Text("Search by filename"))
                .onChange(of: searchText) { _, _ in
                    scheduleSearchApply()
                }
                .onSubmit {
                    applySearchImmediately()
                }
                .onExitCommand {
                    focused.wrappedValue = false
                    showsSearchPopover = false
                }
            if !searchText.isEmpty {
                Button {
                    searchText = ""
                    applySearchImmediately()
                } label: {
                    Image(systemName: "xmark.circle.fill")
                        .font(.system(size: 11))
                        .foregroundStyle(.tertiary)
                }
                .buttonStyle(.plain)
                .accessibilityLabel(Text("Clear"))
            }
        }
        .padding(.horizontal, 7)
        .frame(height: 22)
        .background(.quaternary.opacity(0.75), in: .rect(cornerRadius: 6))
    }

    private func scheduleSearchApply() {
        searchDebounce?.cancel()
        let boundID = tab.id
        searchDebounce = Task {
            try? await Task.sleep(for: .milliseconds(200))
            guard !Task.isCancelled else { return }
            searchDebounce = nil
            guard boundID == lastBoundTabID else { return }
            applySearch(to: tab)
        }
    }

    private func applySearchImmediately() {
        searchDebounce?.cancel()
        searchDebounce = nil
        applySearch(to: tab)
    }

    private func applySearch(to target: WorkspaceTabModel) {
        var filter = target.filter
        let trimmed = searchText.trimmingCharacters(in: .whitespaces)
        let value = trimmed.isEmpty ? nil : trimmed
        guard value != filter.filenameSearch else { return }
        filter.filenameSearch = value
        target.setFilter(filter)
    }

    private func focusFilenameSearch() {
        if layout.showsInlineSearch {
            isInlineSearchFocused = true
        } else {
            showsSearchPopover = true
            DispatchQueue.main.async { isPopoverSearchFocused = true }
        }
    }

    private func syncEditingText() {
        let editing = isInlineSearchFocused || isPopoverSearchFocused
        if tab.project.isEditingText != editing {
            tab.project.isEditingText = editing
        }
    }

    // MARK: - Icon chrome

    private func barIcon(systemImage: String, isActive: Bool) -> some View {
        Image(systemName: systemImage)
            .font(.system(size: 13))
            .foregroundStyle(isActive ? AnyShapeStyle(.tint) : AnyShapeStyle(.secondary))
            .frame(width: 26, height: 24)
            .contentShape(.rect)
    }
}
