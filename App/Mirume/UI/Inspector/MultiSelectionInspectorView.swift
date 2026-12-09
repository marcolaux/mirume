import AppKit
import GRDB
import MirumeCore
import MirumeDB
import MirumeDevelop
import MirumeIngest
import SwiftUI

/// Finder-style summarized Info sidebar for a multi-item grid selection.
///
/// Renders instant in-memory facts immediately (stacked thumbnail fan, count,
/// kind breakdown, deduplicated total size, capture span, camera make/model,
/// dimensions, video duration sum, folders, ratings & color labels) and reads
/// Pass B exposure/lens metadata and shared/partial tags from the local DB
/// once the selection settles — zero per-file NAS reads.
struct MultiSelectionInspectorView: View {
    let model: LibraryProjectModel
    let items: [Asset]
    var showsRating: Bool = true
    var onInteraction: () -> Void = {}
    var onSetColorLabel: ((ColorLabel?) -> Void)? = nil
    @FocusState.Binding var isEditingTags: Bool

    @State private var storedMetadata: [FileID: FileMetadata] = [:]

    /// Stable key for cancelling in-flight DB reads when the selection changes.
    private var selectionKey: [AssetID] { items.map(\.id) }

    private var summary: SelectionSummary {
        let input = items.map { item in
            SelectionSummary.Item(
                assetID: item.id,
                fileID: item.fileID,
                isVirtualCopy: item.isVirtualCopy,
                kind: item.kind,
                size: item.size,
                captureDate: item.captureDate?.date,
                cameraMake: item.cameraMake,
                cameraModel: item.cameraModel,
                pixelWidth: item.pixelWidth,
                pixelHeight: item.pixelHeight,
                durationSeconds: item.durationSeconds,
                folderPath: item.url.deletingLastPathComponent().path(percentEncoded: false),
                isMissing: item.isMissing,
                rating: item.rating,
                isImmichArchived: item.isImmichArchived,
                isImmichFavorite: item.isImmichFavorite
            )
        }
        return SelectionSummary.build(
            from: input,
            metadata: storedMetadata,
            ratingOverrides: model.ratingOverrides
        )
    }

    var body: some View {
        let currentSummary = summary
        VStack(alignment: .leading, spacing: 16) {
            SelectionThumbnailStack(
                items: Array(items.prefix(3)),
                provider: model.provider
            )

            header(for: currentSummary)

            MultiTagEditor(
                model: model,
                assetIDs: selectionKey,
                distinctFileCount: currentSummary.distinctFileCount,
                isFocused: $isEditingTags
            )

            captureSection(for: currentSummary)
            cameraSection(for: currentSummary)
            exposureSection(for: currentSummary)
            imageSection(for: currentSummary)
            videoSection(for: currentSummary)
            fileSection(for: currentSummary)
        }
        .task(id: selectionKey) {
            await loadMetadata()
        }
    }

    // MARK: - Header

    @ViewBuilder
    private func header(for summary: SelectionSummary) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("\(summary.count) Items")
                .font(.headline)
                .monospacedDigit()

            VStack(alignment: .leading, spacing: 2) {
                Text(subtitleLine(for: summary))
                    .foregroundStyle(.secondary)
                if summary.virtualCopyCount > 0 || summary.missingCount > 0 {
                    HStack(spacing: 8) {
                        if summary.virtualCopyCount > 0 {
                            Label(
                                summary.virtualCopyCount == 1
                                    ? String(localized: "1 Virtual Copy")
                                    : String(localized: "\(summary.virtualCopyCount) Virtual Copies"),
                                systemImage: "square.on.square"
                            )
                            .foregroundStyle(.secondary)
                        }
                        if summary.missingCount > 0 {
                            Text("\(summary.missingCount) Missing")
                                .foregroundStyle(.orange)
                        }
                    }
                }
            }
            .font(.caption)
            .fixedSize(horizontal: false, vertical: true)

            if showsRating, let ratingText = ratingLine(for: summary.ratings) {
                HStack(spacing: 6) {
                    if let stars = summary.ratings.uniformStars {
                        RatingGlyphs(rating: Rating(stars: stars))
                            .labelStyle(.iconOnly)
                    } else if summary.ratings.allRejected {
                        RatingGlyphs(rating: Rating(stars: nil, isRejected: true))
                            .labelStyle(.iconOnly)
                    }
                    Text(ratingText)
                        .foregroundStyle(.secondary)
                }
                .font(.caption)
            }

            MultiColorLabelPickerRow(
                state: summary.ratings.colorLabelState,
                onPick: { label in
                    onInteraction()
                    onSetColorLabel?(label)
                }
            )
            .padding(.top, 4)
        }
    }

    private func subtitleLine(for summary: SelectionSummary) -> String {
        var kinds: [String] = []
        if summary.rawCount > 0 {
            kinds.append(
                summary.rawCount == 1
                    ? String(localized: "1 RAW")
                    : String(localized: "\(summary.rawCount) RAW")
            )
        }
        if summary.photoCount > 0 {
            kinds.append(
                summary.photoCount == 1
                    ? String(localized: "1 Photo")
                    : String(localized: "\(summary.photoCount) Photos")
            )
        }
        if summary.videoCount > 0 {
            kinds.append(
                summary.videoCount == 1
                    ? String(localized: "1 Video")
                    : String(localized: "\(summary.videoCount) Videos")
            )
        }
        if summary.otherCount > 0 {
            kinds.append(
                summary.otherCount == 1
                    ? String(localized: "1 Other")
                    : String(localized: "\(summary.otherCount) Other")
            )
        }
        let kindSummary = kinds.joined(separator: ", ")
        let sizeText = MetadataInspectorView.byteCount(summary.totalSize)
        return kindSummary.isEmpty ? sizeText : "\(kindSummary) · \(sizeText)"
    }

    private func ratingLine(for ratings: SelectionSummary.RatingAggregate) -> String? {
        if ratings.uniformStars != nil {
            return String(localized: "All rated the same")
        }
        if ratings.allRejected {
            return String(localized: "All rejected")
        }
        guard ratings.ratedCount > 0 || ratings.rejectedCount > 0 else { return nil }
        var parts: [String] = []
        if let range = ratings.starRange {
            let stars = range.isSingle ? "\(range.lower)★" : "\(range.lower)–\(range.upper)★"
            parts.append(String(localized: "\(stars) (\(ratings.ratedCount) rated)"))
        }
        if ratings.rejectedCount > 0 {
            parts.append(String(localized: "\(ratings.rejectedCount) rejected"))
        }
        return parts.joined(separator: " · ")
    }

    // MARK: - Summarized Sections

    @ViewBuilder
    private func captureSection(for summary: SelectionSummary) -> some View {
        if let range = summary.captureDateRange {
            InspectorSection(title: Text("Capture")) {
                if summary.isSameCaptureDay() {
                    InspectorRow(
                        label: Text("Date"),
                        value: range.lower.formatted(date: .long, time: .omitted)
                    )
                    let timeValue: String = {
                        if abs(range.upper.timeIntervalSince(range.lower)) < 1 {
                            return range.lower.formatted(date: .omitted, time: .standard)
                        }
                        let start = range.lower.formatted(date: .omitted, time: .shortened)
                        let end = range.upper.formatted(date: .omitted, time: .shortened)
                        return start == end
                            ? range.lower.formatted(date: .omitted, time: .standard)
                            : "\(start) – \(end)"
                    }()
                    InspectorRow(label: Text("Time"), value: timeValue)
                } else {
                    InspectorRow(
                        label: Text("From"),
                        value: range.lower.formatted(date: .abbreviated, time: .shortened)
                    )
                    InspectorRow(
                        label: Text("To"),
                        value: range.upper.formatted(date: .abbreviated, time: .shortened)
                    )
                }
            }
        }
    }

    @ViewBuilder
    private func cameraSection(for summary: SelectionSummary) -> some View {
        if summary.hasCameraInfo {
            InspectorSection(title: Text("Camera")) {
                InspectorRow(
                    label: Text("Make"),
                    value: Self.formatStrings(summary.cameraMakes),
                    help: Self.tooltipStrings(summary.cameraMakes)
                )
                InspectorRow(
                    label: Text("Model"),
                    value: Self.formatStrings(summary.cameraModels),
                    help: Self.tooltipStrings(summary.cameraModels)
                )
                InspectorRow(
                    label: Text("Lens"),
                    value: Self.formatStrings(summary.lenses),
                    help: Self.tooltipStrings(summary.lenses)
                )
            }
        }
    }

    @ViewBuilder
    private func exposureSection(for summary: SelectionSummary) -> some View {
        if summary.hasExposureInfo {
            InspectorSection(title: Text("Exposure")) {
                InspectorRow(
                    label: Text("ISO"),
                    value: summary.isoRange.map { range in
                        range.isSingle ? "\(range.lower)" : "\(range.lower) – \(range.upper)"
                    }
                )
                InspectorRow(
                    label: Text("Shutter"),
                    value: summary.shutterRange.map { range in
                        let lo = MetadataInspectorView.shutter(range.lower)
                        let hi = MetadataInspectorView.shutter(range.upper)
                        return lo == hi ? lo : "\(lo) – \(hi)"
                    }
                )
                InspectorRow(
                    label: Text("Aperture"),
                    value: summary.apertureRange.map { range in
                        let lo = String(format: "ƒ/%g", range.lower)
                        let hi = String(format: "ƒ/%g", range.upper)
                        return lo == hi ? lo : "\(lo) – \(hi)"
                    }
                )
                InspectorRow(
                    label: Text("Focal Length"),
                    value: summary.focalLengthRange.map { range in
                        let lo = String(format: "%g", range.lower)
                        let hi = String(format: "%g", range.upper)
                        return lo == hi ? "\(lo) mm" : "\(lo) – \(hi) mm"
                    }
                )
            }
        }
    }

    @ViewBuilder
    private func imageSection(for summary: SelectionSummary) -> some View {
        if summary.hasImageInfo {
            InspectorSection(title: Text("Image")) {
                InspectorRow(
                    label: Text("Dimensions"),
                    value: Self.formatDimensions(summary.dimensions)
                )
                InspectorRow(
                    label: Text("Megapixels"),
                    value: summary.megapixelsRange.map { range in
                        let lo = String(format: "%.1f", range.lower)
                        let hi = String(format: "%.1f", range.upper)
                        return lo == hi ? "\(lo) MP" : "\(lo) – \(hi) MP"
                    }
                )
                InspectorRow(
                    label: Text("Bit Depth"),
                    value: summary.bitDepthRange.map { range in
                        range.isSingle
                            ? String(localized: "\(range.lower) bit")
                            : String(localized: "\(range.lower)–\(range.upper) bit")
                    }
                )
            }
        }
    }

    @ViewBuilder
    private func videoSection(for summary: SelectionSummary) -> some View {
        if summary.hasVideoInfo {
            InspectorSection(title: Text("Video")) {
                InspectorRow(
                    label: Text("Total Duration"),
                    value: summary.totalVideoDuration.map(MetadataInspectorView.duration)
                )
                InspectorRow(
                    label: Text("Frame Rate"),
                    value: summary.frameRateRange.map { range in
                        let lo = String(format: "%g", range.lower)
                        let hi = String(format: "%g", range.upper)
                        return lo == hi ? "\(lo) fps" : "\(lo) – \(hi) fps"
                    }
                )
                InspectorRow(
                    label: Text("Codec"),
                    value: Self.formatStrings(summary.codecs),
                    help: Self.tooltipStrings(summary.codecs)
                )
            }
        }
    }

    @ViewBuilder
    private func fileSection(for summary: SelectionSummary) -> some View {
        InspectorSection(title: Text("File")) {
            let sizeLabel: String = {
                let bytes = MetadataInspectorView.byteCount(summary.totalSize)
                guard summary.distinctFileCount < summary.count else { return bytes }
                return String(localized: "\(bytes) (\(summary.distinctFileCount) files)")
            }()
            InspectorRow(label: Text("Total Size"), value: sizeLabel)

            InspectorRow(
                label: Text("Folder"),
                value: Self.formatFolders(summary.folders),
                help: Self.tooltipStrings(summary.folders)
            )

            InspectorRow(label: Text("Immich"), value: Self.immichSummary(for: summary))
        }

        let revealableURLs = Self.distinctURLs(from: items.filter { !$0.isMissing })
        HStack(spacing: 8) {
            Button {
                guard !revealableURLs.isEmpty else { return }
                NSWorkspace.shared.activateFileViewerSelecting(revealableURLs)
                onInteraction()
            } label: {
                Label("Show in Finder", systemImage: "folder")
            }
            .disabled(revealableURLs.isEmpty)

            Button {
                copySummary(summary)
                onInteraction()
            } label: {
                Label("Copy", systemImage: "doc.on.doc")
            }
        }
        .controlSize(.small)
        .font(.caption)
    }

    // MARK: - Loading

    /// Reads local DB metadata for the selected files after a brief settle so
    /// dragging a marquee doesn't fire dozens of queries per second.
    private func loadMetadata() async {
        let fileIDs = Array(Set(items.map(\.fileID)))
        guard !fileIDs.isEmpty else {
            storedMetadata = [:]
            return
        }
        try? await Task.sleep(for: .milliseconds(120))
        guard !Task.isCancelled else { return }
        let fetched = (try? await model.database.metadata(for: fileIDs)) ?? [:]
        guard !Task.isCancelled else { return }
        storedMetadata = fetched
    }

    // MARK: - Copying

    private func copySummary(_ summary: SelectionSummary) {
        var lines: [String] = [
            String(localized: "\(summary.count) Items"),
            subtitleLine(for: summary),
        ]
        if let range = summary.captureDateRange {
            if summary.isSameCaptureDay() {
                lines.append("Capture: \(range.lower.formatted(date: .long, time: .shortened)) – \(range.upper.formatted(date: .omitted, time: .shortened))")
            } else {
                lines.append("Capture: \(range.lower.formatted(date: .abbreviated, time: .shortened)) – \(range.upper.formatted(date: .abbreviated, time: .shortened))")
            }
        }
        if let models = Self.formatStrings(summary.cameraModels) {
            lines.append("Camera: \(models)")
        }
        if let lenses = Self.formatStrings(summary.lenses) {
            lines.append("Lens: \(lenses)")
        }
        if let folder = Self.formatFolders(summary.folders) {
            lines.append("Folder: \(folder)")
        }
        let pasteboard = NSPasteboard.general
        pasteboard.clearContents()
        pasteboard.setString(lines.joined(separator: "\n"), forType: .string)
    }

    // MARK: - Formatting helpers

    private static func formatStrings(_ value: SelectionSummary.AggregatedValue<String>) -> String? {
        switch value {
        case .none:
            return nil
        case .single(let one):
            return one
        case .multiple(let list):
            if list.count <= 2 {
                return list.joined(separator: ", ")
            }
            let lead = list.prefix(2).joined(separator: ", ")
            let rest = list.count - 2
            return String(localized: "\(lead) +\(rest)")
        }
    }

    private static func tooltipStrings(_ value: SelectionSummary.AggregatedValue<String>) -> String? {
        guard case .multiple(let list) = value else { return nil }
        return list.prefix(12).joined(separator: "\n")
    }

    private static func formatDimensions(
        _ value: SelectionSummary.AggregatedValue<SelectionSummary.PixelDimensions>
    ) -> String? {
        switch value {
        case .none:
            return nil
        case .single(let size):
            return "\(size.width) × \(size.height)"
        case .multiple(let list):
            return String(localized: "Multiple (\(list.count))")
        }
    }

    private static func formatFolders(_ value: SelectionSummary.AggregatedValue<String>) -> String? {
        switch value {
        case .none:
            return nil
        case .single(let path):
            return path
        case .multiple(let list):
            return String(localized: "Multiple folders (\(list.count))")
        }
    }

    private static func immichSummary(for summary: SelectionSummary) -> String? {
        var parts: [String] = []
        if summary.immichArchivedCount > 0 {
            parts.append(String(localized: "\(summary.immichArchivedCount) Archived"))
        }
        if summary.immichFavoriteCount > 0 {
            parts.append(String(localized: "\(summary.immichFavoriteCount) Favorite"))
        }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    private static func distinctURLs(from items: [Asset]) -> [URL] {
        var seen: Set<URL> = []
        var result: [URL] = []
        for item in items {
            let url = item.url
            if seen.insert(url).inserted {
                result.append(url)
            }
        }
        return result
    }
}

// MARK: - Stacked Finder Thumbnail Preview

/// Fanned stack of up to 3 thumbnails from the selection, mirroring macOS
/// Finder's right preview pane for multi-item selections.
private struct SelectionThumbnailStack: View {
    let items: [Asset]
    let provider: ThumbnailProvider

    private static let cardSize = CGSize(width: 100, height: 70)

    var body: some View {
        ZStack {
            // Draw back cards first so the first selected item sits cleanly on top.
            ForEach(Array(items.enumerated()).reversed(), id: \.element.id) { index, item in
                let pose = Self.pose(index: index, count: items.count)
                StackedThumbCard(item: item, provider: provider, size: Self.cardSize)
                    .rotationEffect(.degrees(pose.angle))
                    .offset(x: pose.offsetX, y: pose.offsetY)
            }
        }
        .frame(maxWidth: .infinity)
        .frame(height: Self.cardSize.height + 16)
        .accessibilityHidden(true)
    }

    private static func pose(index: Int, count: Int) -> (angle: Double, offsetX: CGFloat, offsetY: CGFloat) {
        switch count {
        case 2:
            return index == 0 ? (-4, -8, 0) : (6, 10, 2)
        default:
            switch index {
            case 0: return (-1.5, 0, 0)
            case 1: return (7, 15, 2)
            default: return (-8, -15, 3)
            }
        }
    }
}

private struct StackedThumbCard: View {
    let item: Asset
    let provider: ThumbnailProvider
    let size: CGSize

    @State private var image: CGImage?

    var body: some View {
        ZStack {
            if let image {
                Image(decorative: image, scale: 1, orientation: .up)
                    .resizable()
                    .aspectRatio(contentMode: .fill)
            } else {
                Rectangle()
                    .fill(.quaternary)
                    .overlay {
                        Image(systemName: item.kind == .video ? "film" : "photo")
                            .font(.title3)
                            .foregroundStyle(.tertiary)
                    }
            }
        }
        .frame(width: size.width, height: size.height)
        .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
        .overlay {
            RoundedRectangle(cornerRadius: 6, style: .continuous)
                .strokeBorder(.white.opacity(0.45), lineWidth: 1)
        }
        .shadow(color: .black.opacity(0.24), radius: 5, x: 0, y: 2)
        .task(id: item.id) {
            if let cached = provider.cached(item.id) {
                image = cached.image
                return
            }
            image = nil
            let decoded = await provider.image(for: item, priority: .visibleThumbnail)
            guard !Task.isCancelled else { return }
            image = decoded?.image
        }
    }
}

// MARK: - Multi-state Color Label Picker

private struct MultiColorLabelPickerRow: View {
    let state: SelectionSummary.ColorLabelState
    let onPick: (ColorLabel?) -> Void

    var body: some View {
        HStack(spacing: 6) {
            ForEach(ColorLabel.allCases, id: \.self) { label in
                let isAll = state == .all(label)
                let isPartial: Bool = {
                    if case .mixed(let labels) = state { return labels.contains(label) }
                    return false
                }()
                Button {
                    onPick(isAll ? nil : label)
                } label: {
                    Circle()
                        .fill(label.swiftUIColor)
                        .frame(width: 12, height: 12)
                        .overlay {
                            if isAll {
                                Circle()
                                    .strokeBorder(.primary, lineWidth: 1.5)
                                    .padding(-2.5)
                            } else if isPartial {
                                Circle()
                                    .strokeBorder(
                                        .primary.opacity(0.75),
                                        style: StrokeStyle(lineWidth: 1.25, dash: [2.5, 2])
                                    )
                                    .padding(-2.5)
                            }
                        }
                        .padding(2)
                }
                .buttonStyle(.plain)
                .help(label.localizedName)
                .accessibilityLabel(Text(label.localizedName))
            }
            if state.hasAnyLabel {
                Button {
                    onPick(nil)
                } label: {
                    Image(systemName: "xmark.circle.fill")
                        .font(.system(size: 11))
                        .foregroundStyle(.tertiary)
                }
                .buttonStyle(.plain)
                .help(String(localized: "Clear Color Label"))
            }
            if case .mixed = state {
                Text("Mixed")
                    .font(.caption2)
                    .foregroundStyle(.tertiary)
            }
            Spacer(minLength: 0)
        }
    }
}

// MARK: - Batch Tag Editor

/// Finder-style tag editor for multi-item selections: shared tags appear as
/// solid chips, partial tags appear with a dashed border and file count
/// (clicking applies them to all selected files, `×` removes them from all),
/// and typing adds tags across the whole selection.
private struct MultiTagEditor: View {
    let model: LibraryProjectModel
    let assetIDs: [AssetID]
    let distinctFileCount: Int

    @State private var summary: [TagSummary]?
    @State private var draft = ""
    @FocusState.Binding var isFocused: Bool
    @State private var saveFailed = false

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            PanelSectionHeader(title: Text("Tags"))
            chips
            if saveFailed {
                Text("Couldn’t save tags.")
                    .font(.caption2)
                    .foregroundStyle(.orange)
            }
        }
        .task(id: assetIDs) { await follow() }
        .onChange(of: isFocused) { _, focused in
            model.isEditingText = focused
        }
        .onDisappear {
            if isFocused { model.isEditingText = false }
        }
    }

    @ViewBuilder
    private var chips: some View {
        if let summary {
            FlowLayout(spacing: 4) {
                ForEach(summary) { entry in
                    let isShared = entry.count >= distinctFileCount
                    if isShared {
                        sharedChip(entry.tag.name) { remove(entry.tag.name) }
                    } else {
                        partialChip(entry) { applyToAll(entry.tag.name) } onRemove: {
                            remove(entry.tag.name)
                        }
                    }
                }
                addField
            }
            suggestions
        }
    }

    private func sharedChip(_ name: String, onRemove: @escaping () -> Void) -> some View {
        HStack(spacing: 3) {
            Text(name)
            Button(action: onRemove) {
                Image(systemName: "xmark")
                    .font(.system(size: 10, weight: .bold))
                    .padding(.horizontal, 3)
                    .padding(.vertical, 2)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .foregroundStyle(.secondary)
            .help(String(localized: "Remove “\(name)” from all selected items"))
            .accessibilityLabel(String(localized: "Remove tag \(name)"))
        }
        .font(.callout)
        .padding(.horizontal, 7)
        .padding(.vertical, 3)
        .background(.quaternary.opacity(0.6), in: Capsule())
    }

    private func partialChip(
        _ entry: TagSummary,
        onApplyAll: @escaping () -> Void,
        onRemove: @escaping () -> Void
    ) -> some View {
        HStack(spacing: 3) {
            Button(action: onApplyAll) {
                HStack(spacing: 3) {
                    Text(entry.tag.name)
                    Text("(\(entry.count))")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .monospacedDigit()
                }
            }
            .buttonStyle(.plain)
            .help(String(localized: "On \(entry.count) of \(distinctFileCount) items — click to apply to all"))

            Button(action: onRemove) {
                Image(systemName: "xmark")
                    .font(.system(size: 10, weight: .bold))
                    .padding(.horizontal, 3)
                    .padding(.vertical, 2)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .foregroundStyle(.secondary)
            .help(String(localized: "Remove “\(entry.tag.name)” from all selected items"))
            .accessibilityLabel(String(localized: "Remove tag \(entry.tag.name)"))
        }
        .font(.callout)
        .padding(.horizontal, 7)
        .padding(.vertical, 3)
        .background(.quaternary.opacity(0.28), in: Capsule())
        .overlay {
            Capsule()
                .strokeBorder(.secondary.opacity(0.45), style: StrokeStyle(lineWidth: 1, dash: [3, 2]))
        }
    }

    private var addField: some View {
        TextField(String(localized: "Add a tag…"), text: $draft)
            .textFieldStyle(.plain)
            .font(.callout)
            .focused($isFocused)
            .frame(width: 96)
            .onSubmit { commit() }
            .onExitCommand { isFocused = false }
            .onChange(of: draft) { _, text in
                if text.contains(",") { commit() }
            }
    }

    private var sharedTagNames: Set<String> {
        Set((summary ?? []).filter { $0.count >= distinctFileCount }.map(\.tag.name))
    }

    @ViewBuilder
    private var suggestions: some View {
        let prefix = draft.trimmingCharacters(in: .whitespaces)
        let matches = model.allTags
            .filter { tag in !sharedTagNames.contains(tag.name) }
            .filter { tag in
                !prefix.isEmpty
                    && tag.name.range(of: prefix, options: [.anchored, .caseInsensitive, .diacriticInsensitive]) != nil
            }
            .prefix(5)
        if !matches.isEmpty {
            FlowLayout(spacing: 4) {
                ForEach(Array(matches)) { tag in
                    Button(tag.name) {
                        applyToAll(tag.name)
                    }
                    .buttonStyle(.plain)
                    .font(.callout)
                    .padding(.horizontal, 7)
                    .padding(.vertical, 3)
                    .background(.quaternary.opacity(0.3), in: Capsule())
                }
            }
        }
    }

    // MARK: - Editing

    private func commit() {
        let names = draft.split(separator: ",")
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .filter { !$0.isEmpty }
        draft = ""
        guard !names.isEmpty else { return }
        add(names)
    }

    private func applyToAll(_ name: String) {
        draft = ""
        add([name])
    }

    private func add(_ names: [String]) {
        let targets = assetIDs
        Task {
            do {
                try await model.addTags(names, to: targets)
                saveFailed = false
            } catch {
                saveFailed = true
            }
        }
    }

    private func remove(_ name: String) {
        let targets = assetIDs
        Task {
            do {
                try await model.removeTag(name, from: targets)
                saveFailed = false
            } catch {
                saveFailed = true
            }
        }
    }

    // MARK: - Loading

    private func follow() async {
        summary = nil
        guard !assetIDs.isEmpty else { return }
        try? await Task.sleep(for: .milliseconds(120))
        guard !Task.isCancelled else { return }
        do {
            for try await fresh in model.tagSummaryChanges(for: assetIDs) {
                summary = fresh
                saveFailed = false
            }
        } catch {
            guard !Task.isCancelled else { return }
            summary = await model.tagSummary(for: assetIDs)
        }
    }
}
