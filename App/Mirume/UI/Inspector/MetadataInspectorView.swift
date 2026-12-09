import AppKit
import MirumeCore
import MirumeDB
import SwiftUI

/// Everything the app knows about one frame, in one column.
///
/// Two readers behind it, and the split matters on a NAS. The summary at the
/// top comes out of the library — Pass B already read those fields and they
/// cost a local query. Everything below the divider is read from the file
/// itself, once, and only while this panel is open: a full property read per
/// frame is exactly the per-file network round trip the scanning design spends
/// its effort avoiding, so it waits for the selection to settle first.
struct MetadataInspectorView: View {
    let model: LibraryProjectModel
    /// What to describe. The viewer passes the frame on screen; the grid passes
    /// the first item of its selection.
    let item: Asset?
    /// Full selection in grid order when multiple items are selected; renders
    /// the Finder-style summarized view instead of the single-frame inspector.
    var selectedItems: [Asset] = []
    /// How many items the grid has selected, so a multi-selection can say so
    /// instead of silently describing one of them.
    let selectionCount: Int
    /// Total bytes of the selection, the grid's; read only when several are.
    var selectionSize: Int64 = 0
    /// Room for the window chrome when this floats over the viewer, where there
    /// is no toolbar to sit under.
    var topPadding: CGFloat = 0
    /// Clear room below the scroll for the floating foot that lies over this
    /// face: the last control scrolls out from under the pill instead of
    /// catching on it — the pill stack's height plus its margin
    /// (`InspectorPanel.FootHousing`).
    var bottomPadding: CGFloat = 0
    /// The header's rating summary. Hidden where the panel has a strip row
    /// above this face — the viewer, where the row already states the rating
    /// and a second copy underneath it is a duplicate — and kept where
    /// nothing above does (the grid's inspector).
    var showsRating: Bool = true
    /// Hands keyboard focus back to whoever owns it. The viewer needs this —
    /// pressing a button here otherwise leaves the arrows and `Esc` dead — and
    /// the grid, which has no such trouble, leaves it at its default.
    var onInteraction: () -> Void = {}
    /// Applies or clears a color label across the entire multi-selection.
    var onSetSelectionColorLabel: ((ColorLabel?) -> Void)? = nil

    @State private var stored: FileMetadata?
    @State private var full: FullMetadata?
    @State private var isReadingFile = false
    @State private var treatment: LogTreatment?
    /// Whether the note or tag editor has the keyboard. Held here rather than
    /// inside each editor so that a click anywhere else in this panel can close
    /// whichever one is active.
    @FocusState private var isEditingNote: Bool
    @FocusState private var isEditingTags: Bool
    /// Group names the user has folded away.
    ///
    /// Collapsed rather than expanded, so a block nobody has an opinion about
    /// stays open and a maker-note section someone shut stays shut. Global and
    /// persisted, not per file: "I never want to see EXIF" is a statement about
    /// the panel, and re-collapsing it on every frame is the panel forgetting
    /// something it was told. Group names are stable per file *kind*, so this
    /// also means a clip's sections and a still's are remembered separately
    /// without any of them being keyed on a file.
    ///
    /// Stored as JSON rather than a joined string: these names come from the
    /// file's own metadata, and picking a separator that no camera vendor will
    /// ever put in a group name is not a bet worth taking.
    @AppStorage("collapsedInspectorSections") private var collapsedRaw = "[]"

    private var isMultiSelection: Bool {
        selectedItems.count > 1
    }

    private var singleItemTaskID: AssetID? {
        isMultiSelection ? nil : item?.id
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                if isMultiSelection {
                    MultiSelectionInspectorView(
                        model: model,
                        items: selectedItems,
                        showsRating: showsRating,
                        onInteraction: onInteraction,
                        onSetColorLabel: onSetSelectionColorLabel,
                        isEditingTags: $isEditingTags
                    )
                } else if let item {
                    header(for: item)
                    if selectionCount > 1 { selectionSummary }
                    // Above the readings, below the filename. It is the only
                    // part of this panel the user wrote, so it does not belong
                    // underneath eight blocks of EXIF — and when there is no
                    // note it collapses to a single button, so an empty one
                    // costs the metadata nothing.
                    //
                    // Keyed on the item so arrowing to the next frame builds a
                    // fresh editor rather than reusing one, which would show
                    // the previous note for as long as the read takes.
                    NoteEditor(model: model, assetID: item.id, isFocused: $isEditingNote)
                        .id(item.id)
                    // The user's other words, directly under their first ones:
                    // tags are written text too, and they feed the toolbar's
                    // filter. Keyed like the note editor, so arrowing to the
                    // next frame builds a fresh one.
                    TagEditor(model: model, assetID: item.id, isFocused: $isEditingTags)
                        .id(item.id)
                    summary(for: item)
                    fileSection(for: item)
                    fullMetadata
                } else {
                    empty
                }
            }
            .padding(.horizontal, 16)
            .padding(.top, topPadding + 14)
            .padding(.bottom, 24 + bottomPadding)
            .frame(maxWidth: .infinity, alignment: .leading)
            // Clicking anywhere else in the panel finishes the note or tag
            // input. A plain tap gesture rather than a simultaneous one, so
            // the buttons, the disclosure triangles and the editors themselves
            // still get their own clicks first — this only runs when nothing
            // else wanted it.
            .contentShape(.rect)
            .onTapGesture {
                isEditingNote = false
                isEditingTags = false
            }
        }
        .scrollBounceBehavior(.basedOnSize)
        // Moving focus directly between the note and tag fields can fire the
        // outgoing field's `false` after the incoming field's `true`; keep the
        // shared flag true whenever either editor holds focus.
        .onChange(of: isEditingNote) { _, _ in
            if isEditingNote || isEditingTags { model.isEditingText = true }
        }
        .onChange(of: isEditingTags) { _, _ in
            if isEditingNote || isEditingTags { model.isEditingText = true }
        }
        // Keyed on the single item, so arrowing through the viewer cancels the
        // read in flight rather than queueing one behind it, and a multi-item
        // selection runs no single-file NAS read.
        .task(id: singleItemTaskID) { await load() }
    }

    // MARK: - Header

    @ViewBuilder
    private func header(for item: Asset) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(item.filename)
                .font(.headline)
                .lineLimit(3)
                .textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)

            HStack(spacing: 6) {
                Label(item.kind.inspectorName, systemImage: item.kind.symbolName)
                    .labelStyle(.titleAndIcon)
                // A version of the file, not a second file: everything below
                // the header describes the bytes it shares with its original.
                if let number = item.copyNumber {
                    Label("Virtual Copy \(number)", systemImage: "square.on.square")
                        .labelStyle(.titleAndIcon)
                }
                if item.isMissing {
                    Text("Missing")
                        .foregroundStyle(.orange)
                }
                Spacer(minLength: 0)
                if showsRating {
                    RatingSummary(rating: item.rating)
                }
            }
            .font(.caption)
            .foregroundStyle(.secondary)

            ColorLabelPickerRow(
                selected: (model.ratingOverrides[item.id] ?? item.rating).colorLabel,
                onPick: { label in
                    onInteraction()
                    let current = model.ratingOverrides[item.id] ?? item.rating
                    model.setColorLabel(label, for: item.id, current: current)
                }
            )
            .padding(.top, 4)
        }
    }

    private var selectionSummary: some View {
        // The panel describes one frame; when several are selected it has to say
        // which one, or the numbers read as being about the whole selection.
        VStack(alignment: .leading, spacing: 2) {
            Text("Showing the first of \(selectionCount) selected items")
            Text("\(byteCount(selectionSize)) in total")
        }
        .font(.caption)
        .foregroundStyle(.secondary)
        .fixedSize(horizontal: false, vertical: true)
    }

    private var empty: some View {
        ContentUnavailableView {
            Label("Nothing selected", systemImage: "info.circle")
        } description: {
            Text("Select an item to see its metadata.")
        }
        .padding(.top, 40)
    }

    // MARK: - The library's answer

    @ViewBuilder
    private func summary(for item: Asset) -> some View {
        if let date = item.captureDate {
            InspectorSection(title: Text("Capture")) {
                InspectorRow(
                    label: Text("Date"),
                    value: date.date.formatted(date: .long, time: .omitted)
                )
                InspectorRow(
                    label: Text("Time"),
                    value: date.date.formatted(date: .omitted, time: .standard)
                )
                InspectorRow(label: Text("Source"), value: date.source.inspectorName)
                if let offset = date.utcOffsetSeconds {
                    InspectorRow(label: Text("UTC Offset"), value: Self.offset(offset))
                }
            }
        }

        let make = item.cameraMake ?? stored?.cameraMake
        let cameraModel = item.cameraModel ?? stored?.cameraModel
        if make != nil || cameraModel != nil || stored?.lensModel != nil {
            InspectorSection(title: Text("Camera")) {
                InspectorRow(label: Text("Make"), value: make)
                InspectorRow(label: Text("Model"), value: cameraModel)
                InspectorRow(label: Text("Lens"), value: stored?.lensModel)
            }
        }

        if let stored, stored.iso != nil || stored.exposureTimeSeconds != nil
            || stored.fNumber != nil || stored.focalLengthMM != nil {
            InspectorSection(title: Text("Exposure")) {
                InspectorRow(label: Text("ISO"), value: stored.iso.map(String.init))
                InspectorRow(
                    label: Text("Shutter"),
                    value: stored.exposureTimeSeconds.map(Self.shutter)
                )
                InspectorRow(
                    label: Text("Aperture"),
                    value: stored.fNumber.map { String(format: "ƒ/%g", $0) }
                )
                InspectorRow(
                    label: Text("Focal Length"),
                    value: stored.focalLengthMM.map { String(format: "%g mm", $0) }
                )
            }
        }

        if item.pixelWidth != nil || item.orientation != nil {
            InspectorSection(title: Text("Image")) {
                if let width = item.pixelWidth, let height = item.pixelHeight {
                    InspectorRow(label: Text("Dimensions"), value: "\(width) × \(height)")
                    InspectorRow(
                        label: Text("Megapixels"),
                        value: String(format: "%.1f MP", Double(width * height) / 1_000_000)
                    )
                }
                InspectorRow(
                    label: Text("Orientation"),
                    value: item.orientation.map(Self.orientation)
                )
                InspectorRow(
                    label: Text("Bit Depth"),
                    value: stored?.bitsPerComponent.map { String(localized: "\($0) bit") }
                )
            }
        }

        if item.kind == .video {
            InspectorSection(title: Text("Video")) {
                InspectorRow(
                    label: Text("Duration"),
                    value: (item.durationSeconds ?? stored?.durationSeconds).map(Self.duration)
                )
                InspectorRow(
                    label: Text("Frame Rate"),
                    value: stored?.frameRate.map { String(format: "%g fps", $0) }
                )
                InspectorRow(label: Text("Codec"), value: stored?.codecFourCC)
                // The one field in this panel that is a judgement rather than a
                // reading, so it says whose judgement it is: a user's choice, a
                // camera-wide rule and a guess off the container are three very
                // different grounds for the same word on screen.
                InspectorRow(label: Text("Log Profile"), value: logDescription)
            }
        }
    }

    private var logDescription: String? {
        guard let treatment else { return nil }
        guard let profile = treatment.profile else {
            guard treatment.assessment != nil else { return nil }
            return String(localized: "Not log")
        }
        if treatment.isUserSpecified {
            return String(localized: "\(profile.displayName) — set by you")
        }
        switch treatment.confidence {
        case .high: return profile.displayName
        case .medium: return String(localized: "\(profile.displayName) — likely")
        case .low, .none: return String(localized: "\(profile.displayName) — possible")
        }
    }

    /// How Immich shows the file, for one that is an Immich asset. Archived
    /// is the one that matters: those are hidden from the Immich timeline and
    /// shown here, so the panel says which they are.
    static func immichStatus(for item: Asset) -> String? {
        guard let visibility = item.immichVisibility else { return nil }
        var parts = [visibility == "archive"
            ? String(localized: "Archived")
            : String(localized: "In timeline")]
        if item.isImmichFavorite { parts.append(String(localized: "Favorite")) }
        return parts.joined(separator: " · ")
    }

    @ViewBuilder
    private func fileSection(for item: Asset) -> some View {
        InspectorSection(title: Text("File")) {
            InspectorRow(label: Text("Size"), value: byteCount(item.size))
            InspectorRow(
                label: Text("Folder"),
                value: item.url.deletingLastPathComponent().path(percentEncoded: false)
            )
            if let rating = stored?.externalRating {
                // Ratings someone else's app wrote. Named as external, because
                // this app's own rating lives in its database and the two can
                // legitimately disagree.
                InspectorRow(label: Text("XMP Rating"), value: String(rating))
            }
            InspectorRow(label: Text("XMP Label"), value: stored?.externalLabel)
            InspectorRow(label: Text("Immich"), value: Self.immichStatus(for: item))
        }

        HStack(spacing: 8) {
            Button {
                NSWorkspace.shared.activateFileViewerSelecting([item.url])
                onInteraction()
            } label: {
                Label("Show in Finder", systemImage: "folder")
            }
            .disabled(item.isMissing)

            Button {
                copyAll(for: item)
                onInteraction()
            } label: {
                Label("Copy", systemImage: "doc.on.doc")
            }
        }
        .controlSize(.small)
        .font(.caption)
    }

    // MARK: - The file's own answer

    @ViewBuilder
    private var fullMetadata: some View {
        Divider()

        if let full {
            if let failure = full.failure {
                Text(failure)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            ForEach(full.groups) { group in
                InspectorDisclosure(
                    title: group.name,
                    isExpanded: Binding(
                        get: { !collapsed.contains(group.name) },
                        set: { expanded in
                            var names = collapsed
                            if expanded { names.remove(group.name) }
                            else { names.insert(group.name) }
                            collapsed = names
                        }
                    )
                ) {
                    ForEach(group.entries) { entry in
                        InspectorRow(
                            label: Text(verbatim: entry.label),
                            value: entry.value,
                            help: entry.key
                        )
                    }
                }
            }
        } else if isReadingFile {
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text("Reading the file…")
            }
            .font(.caption)
            .foregroundStyle(.secondary)
        }
    }

    // MARK: - Collapsed sections

    /// Decoded on read and encoded on write. A dozen short strings, touched
    /// when a disclosure triangle is clicked and read once per group per pass —
    /// cheap enough that keeping a parsed copy in `@State` beside the stored
    /// one would only be a second source of truth to get out of step.
    private var collapsed: Set<String> {
        get {
            let data = Data(collapsedRaw.utf8)
            return Set((try? JSONDecoder().decode([String].self, from: data)) ?? [])
        }
        nonmutating set {
            // Sorted so the stored string is stable: an unordered set would
            // rewrite defaults with the same contents in a different order.
            guard let data = try? JSONEncoder().encode(newValue.sorted()),
                  let text = String(data: data, encoding: .utf8)
            else { return }
            collapsedRaw = text
        }
    }

    // MARK: - Loading

    private func load() async {
        stored = nil
        full = nil
        treatment = nil
        isReadingFile = false
        guard !isMultiSelection, let item else { return }

        // The library first, and unconditionally: it is a local query, it is
        // what fills the summary, and it must not be held up behind a read of a
        // file that may be on a sleeping NAS.
        stored = try? await model.database.metadata(for: [item.fileID])[item.fileID]
        if item.kind == .video {
            treatment = await model.logCorrections.storedTreatment(for: item)
        }

        // Then the file, once the selection has stopped moving. Holding down an
        // arrow key in the viewer walks through dozens of frames; without this
        // gate each one would start a property read of a file nobody stopped
        // on, and on a network volume those queue up behind the picture the
        // user is actually waiting for.
        try? await Task.sleep(for: .milliseconds(250))
        guard !Task.isCancelled else { return }

        isReadingFile = true
        let result = await model.metadataReader.metadata(for: item)
        guard !Task.isCancelled else { return }
        full = result
        isReadingFile = false
    }

    // MARK: - Copying

    /// The whole panel as plain text. What someone pastes into a support thread
    /// or a shot log; per-row selection covers the single-value case.
    private func copyAll(for item: Asset) {
        var lines = [item.filename, item.url.path(percentEncoded: false)]
        if let date = item.captureDate {
            lines.append("Capture: \(date.date.formatted(date: .long, time: .standard))")
        }
        for group in full?.groups ?? [] {
            lines.append("")
            lines.append("[\(group.name)]")
            for entry in group.entries {
                lines.append("\(entry.label): \(entry.value)")
            }
        }
        let pasteboard = NSPasteboard.general
        pasteboard.clearContents()
        pasteboard.setString(lines.joined(separator: "\n"), forType: .string)
    }

    // MARK: - Formatting

    static func byteCount(_ size: Int64) -> String {
        size.formatted(.byteCount(style: .file))
    }

    private func byteCount(_ size: Int64) -> String {
        Self.byteCount(size)
    }

    private static func offset(_ seconds: Int) -> String {
        let sign = seconds < 0 ? "−" : "+"
        let total = abs(seconds)
        return String(format: "UTC%@%02d:%02d", sign, total / 3600, (total % 3600) / 60)
    }

    /// `1/250` below a second, `2.5 s` above it — the way a shutter speed is
    /// written on a dial rather than the way EXIF stores it.
    static func shutter(_ seconds: Double) -> String {
        guard seconds > 0 else { return "—" }
        if seconds >= 1 { return String(format: "%g s", seconds) }
        return "1/\(Int((1 / seconds).rounded()))"
    }

    static func duration(_ seconds: Double) -> String {
        let total = Int(seconds.rounded())
        let hours = total / 3600
        let minutes = (total % 3600) / 60
        let remainder = total % 60
        if hours > 0 { return String(format: "%d:%02d:%02d", hours, minutes, remainder) }
        return String(format: "%d:%02d", minutes, remainder)
    }

    /// EXIF's eight orientations, named. The number on its own tells nobody
    /// anything, and 6 versus 8 is the difference between a portrait frame
    /// rotated the right way and the wrong way.
    private static func orientation(_ value: Int) -> String {
        switch value {
        case 1: return String(localized: "Normal")
        case 2: return String(localized: "Mirrored")
        case 3: return String(localized: "Rotated 180°")
        case 4: return String(localized: "Mirrored, rotated 180°")
        case 5: return String(localized: "Mirrored, rotated 90° CW")
        case 6: return String(localized: "Rotated 90° CW")
        case 7: return String(localized: "Mirrored, rotated 90° CCW")
        case 8: return String(localized: "Rotated 90° CCW")
        default: return String(value)
        }
    }
}

// MARK: - Pieces

/// A titled block of rows.
///
/// The rows drop themselves when they have no value, so a block whose call site
/// has decided it is worth showing at all never ends up as a heading over eight
/// dashes — which is what a phone JPEG next to a RAW frame would otherwise
/// look like.
struct InspectorSection<Content: View>: View {
    let title: Text
    @ViewBuilder let content: Content

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            PanelSectionHeader(title: title)
            content
        }
    }
}

/// One label/value pair. A nil or empty value draws nothing at all rather than
/// a placeholder: a panel of dashes is harder to read than a short panel.
struct InspectorRow: View {
    let label: Text
    let value: String?
    /// The key the file actually uses, when the label is a prettified version
    /// of it. On hover, for anyone cross-referencing a vendor spec.
    var help: String?

    var body: some View {
        if let value, !value.isEmpty {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                label
                    .foregroundStyle(.secondary)
                    .frame(width: 104, alignment: .leading)
                    .fixedSize(horizontal: false, vertical: true)
                Text(value)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .font(.caption)
            .monospacedDigit()
            .help(help ?? "")
        }
    }
}

/// A foldable raw block. Small enough that a dozen of them stack quietly:
/// the fold handling is shared with the Edit face's sections through
/// `PanelSectionHeader`.
private struct InspectorDisclosure<Content: View>: View {
    let title: String
    @Binding var isExpanded: Bool
    @ViewBuilder let content: Content
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            PanelSectionHeader(
                title: Text(verbatim: title),
                isExpanded: isExpanded,
                // The chevron turns and the block slides in; under Reduce
                // Motion it simply opens.
                onToggle: { withAnimation(reduceMotion ? nil : .snappy(duration: 0.18)) { isExpanded.toggle() } }
            )
            if isExpanded { content }
        }
    }
}

/// The rating, read-only. Rating happens on the keyboard and in the viewer's
/// pill; a second editable control in the same window is how the two get out
/// of step. Glyphs come from `RatingGlyphs`, so a rating cannot look like two
/// different things depending on which surface shows it. A frame with no
/// rating stays silent — the header has nothing to read out.
private struct RatingSummary: View {
    let rating: Rating

    var body: some View {
        HStack(spacing: 4) {
            if let color = rating.colorLabel {
                Circle()
                    .fill(color.swiftUIColor)
                    .frame(width: 8, height: 8)
                    .accessibilityLabel(Text(color.localizedName))
            }
            if rating.isRejected || rating.stars != nil {
                RatingGlyphs(rating: rating)
                    .labelStyle(.iconOnly)
            }
        }
    }
}

private struct ColorLabelPickerRow: View {
    let selected: ColorLabel?
    let onPick: (ColorLabel?) -> Void

    var body: some View {
        HStack(spacing: 6) {
            ForEach(ColorLabel.allCases, id: \.self) { label in
                let isSelected = selected == label
                Button {
                    onPick(isSelected ? nil : label)
                } label: {
                    Circle()
                        .fill(label.swiftUIColor)
                        .frame(width: 12, height: 12)
                        .overlay {
                            if isSelected {
                                Circle()
                                    .strokeBorder(.primary, lineWidth: 1.5)
                                    .padding(-2.5)
                            }
                        }
                        .padding(2)
                }
                .buttonStyle(.plain)
                .help(label.localizedName)
                .accessibilityLabel(Text(label.localizedName))
            }
            if selected != nil {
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
            Spacer(minLength: 0)
        }
    }
}

private extension MediaKind {
    var inspectorName: String {
        switch self {
        case .photo: return String(localized: "Photo")
        case .raw: return String(localized: "RAW")
        case .video: return String(localized: "Video")
        case .companion: return String(localized: "Companion File")
        case .unsupported: return String(localized: "Unsupported")
        }
    }

    var symbolName: String {
        switch self {
        case .photo: return "photo"
        case .raw: return "camera.aperture"
        case .video: return "film"
        case .companion, .unsupported: return "doc"
        }
    }
}

private extension CaptureDate.Source {
    var inspectorName: String {
        switch self {
        case .exifOriginal: return String(localized: "EXIF")
        case .containerMetadata: return String(localized: "Container metadata")
        case .filesystemModification: return String(localized: "File date — EXIF not read yet")
        }
    }
}
