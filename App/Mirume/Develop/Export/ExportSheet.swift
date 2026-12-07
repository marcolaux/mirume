import MirumeDevelop
import SwiftUI

/// File ▸ Export…: Capture One's process recipes. Tick presets (or a group)
/// on the left, edit the selected one on the right; every ticked preset is
/// written for every photo. What will be written, where, and what can't be
/// is summed up at the bottom before anything happens.
struct ExportSheet: View {
    let model: ExportModel

    @State private var confirmingDelete = false

    var body: some View {
        VStack(spacing: 0) {
            Text(title)
                .font(.title3.weight(.semibold))
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding([.horizontal, .top], 20)
                .padding(.bottom, 12)
            Divider()
            HStack(spacing: 0) {
                ExportPresetList(model: model, confirmingDelete: $confirmingDelete)
                    .frame(width: 240)
                Divider()
                editor
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            .frame(height: 430)
            Divider()
            ExportSummaryBar(model: model)
        }
        .frame(width: 800)
        .confirmationDialog(deleteTitle, isPresented: $confirmingDelete) {
            Button("Delete", role: .destructive) { model.deleteSelection() }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("It is also taken out of \(model.groupsUsingSelection.map(\.name).formatted(.list(type: .and))).")
        }
    }

    private var title: String {
        let count = model.targets.count
        if model.hasClips {
            return count == 1 ? String(localized: "Export Clip") : String(localized: "Export \(count) Items")
        }
        return count == 1 ? String(localized: "Export Photo") : String(localized: "Export \(count) Photos")
    }

    private var deleteTitle: String {
        guard case .preset(let id) = model.presets.selection, let preset = model.presets.preset(id) else { return "" }
        return String(localized: "Delete “\(preset.name)”?")
    }

    @ViewBuilder
    private var editor: some View {
        switch model.presets.selection {
        case .preset(let id):
            if let preset = model.presets.preset(id) {
                ExportPresetEditor(model: model, preset: preset).id(id)
            } else {
                placeholder
            }
        case .group(let id):
            if let group = model.presets.group(id) {
                ExportGroupEditor(model: model, group: group).id(id)
            } else {
                placeholder
            }
        case nil:
            placeholder
        }
    }

    private var placeholder: some View {
        Text("Select a preset to see its settings.")
            .foregroundStyle(.secondary)
    }
}

// MARK: - The list

/// Groups, then presets. A checkbox ticks for this export; a click on the
/// name selects for editing.
private struct ExportPresetList: View {
    let model: ExportModel
    @Binding var confirmingDelete: Bool

    var body: some View {
        VStack(spacing: 0) {
            List(selection: Binding(get: { model.presets.selection }, set: { model.select($0) })) {
                if !model.presets.groups.isEmpty {
                    Section("Groups") {
                        ForEach(model.presets.groups) { group in
                            HStack(spacing: 6) {
                                groupCheckbox(group)
                                Text(group.name).lineLimit(1)
                            }
                            .tag(ExportPresetLibrary.Selection.group(group.id))
                        }
                    }
                }
                Section("Presets") {
                    ForEach(model.presets.presets) { preset in
                        HStack(spacing: 6) {
                            Toggle(isOn: Binding(get: { model.presets.checked.contains(preset.id) },
                                                 set: { model.setChecked(preset.id, $0) })) { EmptyView() }
                                .toggleStyle(.checkbox)
                                .labelsHidden()
                                .accessibilityLabel(Text("Export with \(preset.name)"))
                            VStack(alignment: .leading, spacing: 1) {
                                Text(preset.name).lineLimit(1)
                                Text(ExportPresetDescription.short(preset))
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                                    .lineLimit(1)
                            }
                        }
                        .tag(ExportPresetLibrary.Selection.preset(preset.id))
                    }
                }
            }
            .listStyle(.inset)
            // A List's own scroller left a phantom strip; it scrolls without one.
            .scrollIndicators(.never)

            Divider()
            HStack(spacing: 4) {
                Menu {
                    Button("New Preset") { model.addPreset() }
                    Button("New Group of the Ticked Presets") { model.addGroup() }
                } label: {
                    Image(systemName: "plus")
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()
                .help("Add a preset, or a group of the presets ticked now")
                .accessibilityLabel(Text("Add"))

                Button {
                    model.duplicateSelection()
                } label: {
                    Image(systemName: "plus.square.on.square")
                }
                .help("Duplicate the selected preset or group")
                .accessibilityLabel(Text("Duplicate"))
                .disabled(model.presets.selection == nil)

                Button {
                    if model.groupsUsingSelection.isEmpty {
                        model.deleteSelection()
                    } else {
                        confirmingDelete = true
                    }
                } label: {
                    Image(systemName: "minus")
                }
                .help("Delete the selected preset or group")
                .accessibilityLabel(Text("Delete"))
                .disabled(model.presets.selection == nil)

                Spacer()

                Menu {
                    Button("Restore Built-in Presets") { model.restoreBuiltIns() }
                } label: {
                    Image(systemName: "ellipsis.circle")
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()
                .help("More")
                .accessibilityLabel(Text("More"))
            }
            .buttonStyle(.borderless)
            .padding(.horizontal, 10)
            .padding(.vertical, 6)
        }
    }

    /// A real mixed-state checkbox over the group's members: a click ticks
    /// them all, or unticks them all when they already are.
    private func groupCheckbox(_ group: ExportPresetGroup) -> some View {
        let members = group.members.filter { model.presets.preset($0) != nil }.map { id in
            Binding(get: { model.presets.checked.contains(id) }, set: { model.setChecked(id, $0) })
        }
        return Toggle(sources: members, isOn: \.self) { EmptyView() }
            .toggleStyle(.checkbox)
            .labelsHidden()
            .disabled(members.isEmpty)
            .accessibilityLabel(Text("Export with \(group.name)"))
    }
}

// MARK: - Describing a preset

enum ExportPresetDescription {
    /// "2048 px · JPEG 85", for the list.
    static func short(_ preset: ExportPreset) -> String {
        [size(preset.options.size), format(preset.options.format)].joined(separator: " · ")
    }

    static func size(_ size: ExportOptions.Size) -> String {
        switch size {
        case .original: String(localized: "Original size")
        case .longEdge(let px): String(localized: "\(px) px")
        case .shortEdge(let px): String(localized: "\(px) px short edge")
        case .fit(let width, let height): "\(width) × \(height)"
        case .percent(let p): "\(Int(p.rounded())) %"
        }
    }

    static func format(_ format: ExportOptions.Format) -> String {
        switch format {
        case .jpeg(let q): "JPEG \(Int((q * 100).rounded()))"
        case .heif8(let q), .heif10(let q), .heif10HDR(let q): "HEIF \(Int((q * 100).rounded()))"
        case .tiff8, .tiff16: "TIFF"
        case .png: "PNG"
        }
    }
}

// MARK: - The preset editor

private struct ExportPresetEditor: View {
    let model: ExportModel
    let preset: ExportPreset

    private enum FormatKind: String, CaseIterable, Identifiable {
        case jpeg, heif8, heif10, heif10HDR, tiff8, tiff16, png
        var id: String { rawValue }
        var title: LocalizedStringKey {
            switch self {
            case .jpeg: "JPEG"
            case .heif8: "HEIF (8-bit)"
            case .heif10: "HEIF (10-bit)"
            case .heif10HDR: "HEIF (10-bit HDR)"
            case .tiff8: "TIFF (8-bit)"
            case .tiff16: "TIFF (16-bit)"
            case .png: "PNG"
            }
        }
        var hasQuality: Bool { self == .jpeg || self == .heif8 || self == .heif10 || self == .heif10HDR }

        init(_ format: ExportOptions.Format) {
            self = switch format {
            case .jpeg: .jpeg
            case .heif8: .heif8
            case .heif10: .heif10
            case .heif10HDR: .heif10HDR
            case .tiff8: .tiff8
            case .tiff16: .tiff16
            case .png: .png
            }
        }

        func format(quality: Double) -> ExportOptions.Format {
            switch self {
            case .jpeg: .jpeg(quality: quality)
            case .heif8: .heif8(quality: quality)
            case .heif10: .heif10(quality: quality)
            case .heif10HDR: .heif10HDR(quality: quality)
            case .tiff8: .tiff8
            case .tiff16: .tiff16
            case .png: .png
            }
        }
    }

    private enum LocationKind: Hashable {
        case nextToOriginal, chosen, fixed
    }

    // MARK: Bindings into the preset

    private func edit(_ change: (inout ExportPreset) -> Void) {
        var copy = model.presets.preset(preset.id) ?? preset
        change(&copy)
        model.update(copy)
    }

    private func binding<T>(_ keyPath: WritableKeyPath<ExportPreset, T>) -> Binding<T> {
        Binding(get: { (model.presets.preset(preset.id) ?? preset)[keyPath: keyPath] },
                set: { value in edit { $0[keyPath: keyPath] = value } })
    }

    private var quality: Double {
        switch preset.options.format {
        case .jpeg(let q), .heif8(let q), .heif10(let q), .heif10HDR(let q): q
        default: 0.9
        }
    }

    private var locationKind: LocationKind {
        switch preset.location.base {
        case .nextToOriginal: .nextToOriginal
        case .chosenWhenExporting: .chosen
        case .folder: .fixed
        }
    }

    private func setLocationKind(_ kind: LocationKind) {
        guard kind != locationKind else { return }
        switch kind {
        case .nextToOriginal:
            edit {
                $0.location.base = .nextToOriginal
                if $0.location.subfolder.trimmingCharacters(in: .whitespaces).isEmpty {
                    $0.location.subfolder = ExportLocation.defaultSubfolder
                }
            }
        case .chosen:
            edit { $0.location.base = .chosenWhenExporting }
        case .fixed:
            edit { $0.location.base = .folder(path: "") }
            // After the picker's click has finished, not inside it.
            let id = preset.id
            Task { model.chooseFixedFolder(for: id) }
        }
    }

    var body: some View {
        Form {
            Section {
                TextField("Name", text: binding(\.name))
            }

            Section {
                Picker("Format", selection: Binding(
                    get: { FormatKind(preset.options.format) },
                    set: { kind in edit { $0.options.format = kind.format(quality: quality) } }
                )) {
                    ForEach(FormatKind.allCases) { Text($0.title).tag($0) }
                }
                if FormatKind(preset.options.format) == .heif10HDR {
                    Text("HDR highlights come from RAWs with High Dynamic Range on in Base Characteristics; anything else exports as a standard picture.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if FormatKind(preset.options.format).hasQuality {
                    LabeledContent("Quality") {
                        HStack {
                            Slider(value: Binding(
                                get: { quality * 100 },
                                set: { value in edit { $0.options.format = FormatKind($0.options.format).format(quality: value / 100) } }
                            ), in: 40...100, step: 1)
                            Text(verbatim: "\(Int((quality * 100).rounded()))")
                                .monospacedDigit()
                                .frame(width: 30, alignment: .trailing)
                        }
                    }
                }
                sizeRows
                frameRows
                Picker("Color Space", selection: binding(\.options.colorSpace)) {
                    Text("sRGB").tag(ExportOptions.ColorSpace.sRGB)
                    Text("Display P3").tag(ExportOptions.ColorSpace.displayP3)
                    Text("Adobe RGB (1998)").tag(ExportOptions.ColorSpace.adobeRGB1998)
                }
                Picker("Metadata", selection: binding(\.options.metadata)) {
                    Text("All").tag(ExportOptions.Metadata.all)
                    Text("All Except Location").tag(ExportOptions.Metadata.noGPS)
                    Text("None").tag(ExportOptions.Metadata.none)
                }
                Picker("Clips", selection: binding(\.clips)) {
                    Text("HEVC").tag(ExportPreset.ClipFormat.hevc)
                    Text("ProRes 422").tag(ExportPreset.ClipFormat.prores422)
                    Text("Don't Export Clips").tag(ExportPreset.ClipFormat.skip)
                }
                if model.hasClips, preset.clips != .skip {
                    Text("Clips take this size, never enlarged, with their edit and log footage as it is shown. Format, quality and color are for photos.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }

            Section {
                locationRows
                LabeledContent("File Name") {
                    HStack(spacing: 4) {
                        TextField("File Name", text: binding(\.options.naming), prompt: Text(verbatim: "{name}-{preset}"))
                            .labelsHidden()
                        TokenMenu(tokens: ExportTemplate.nameTokens) { token in edit { $0.options.naming += token } }
                    }
                }
                LabeledContent("File Tag") {
                    TextField("File Tag", text: Binding(
                        get: { preset.fileTag },
                        set: { value in edit { $0.fileTag = ExportTemplate.cleanTag(value) } }
                    ))
                    .labelsHidden()
                }
                Text("{name} the original’s name, {preset} this file tag, {date} the capture date, {counter} the position in the export.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                if let example = model.example(for: preset) {
                    LabeledContent("Example") {
                        Text(verbatim: Self.display(example.folder, preset: preset) + example.file)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                            .truncationMode(.head)
                    }
                }
            }
        }
        .formStyle(.grouped)
    }

    /// A row in the value column with no label of its own.
    private func unlabeled<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        LabeledContent { content() } label: { Text(verbatim: " ") }
    }

    // MARK: Size

    @ViewBuilder
    private var sizeRows: some View {
        Picker("Size", selection: Binding(
            get: { preset.options.size.kind },
            set: { kind in edit { $0.options.size = $0.options.size.converted(to: kind) } }
        )) {
            Text("Original Size").tag(ExportOptions.Size.Kind.original)
            Text("Long Edge").tag(ExportOptions.Size.Kind.longEdge)
            Text("Short Edge").tag(ExportOptions.Size.Kind.shortEdge)
            Text("Fit in Box").tag(ExportOptions.Size.Kind.fit)
            Text("Percent").tag(ExportOptions.Size.Kind.percent)
        }
        switch preset.options.size {
        case .original:
            EmptyView()
        case .longEdge(let px):
            unlabeled {
                pixelField(px) { value in .longEdge(value) }
            }
        case .shortEdge(let px):
            unlabeled {
                pixelField(px) { value in .shortEdge(value) }
            }
        case .fit(let width, let height):
            unlabeled {
                HStack(spacing: 6) {
                    IntegerField(value: width) { value in edit { $0.options.size = .fit(width: value, height: height) } }
                    Text(verbatim: "×").foregroundStyle(.secondary)
                    IntegerField(value: height) { value in edit { $0.options.size = .fit(width: width, height: value) } }
                    Text("pixels").foregroundStyle(.secondary)
                }
            }
        case .percent(let p):
            unlabeled {
                HStack(spacing: 6) {
                    IntegerField(value: Int(p.rounded())) { value in edit { $0.options.size = .percent(Double(min(value, 400))) } }
                    Text(verbatim: "%").foregroundStyle(.secondary)
                }
            }
        }
        if preset.options.size != .original {
            Toggle("Don't enlarge", isOn: binding(\.options.dontEnlarge))
        }
    }

    private func pixelField(_ value: Int, _ size: @escaping (Int) -> ExportOptions.Size) -> some View {
        HStack(spacing: 6) {
            IntegerField(value: value) { value in edit { $0.options.size = size(min(value, 30_000)) } }
            Text("pixels").foregroundStyle(.secondary)
        }
    }

    // MARK: Frame

    /// A plain white or black frame around the picture, added outside the
    /// size chosen above.
    @ViewBuilder
    private var frameRows: some View {
        Picker("Frame", selection: Binding(
            get: { preset.options.frame?.shade },
            set: { shade in edit { options in
                options.options.frame = shade.map { .init(width: options.options.frame?.width ?? 4, shade: $0) }
            } }
        )) {
            Text("No Frame").tag(ExportOptions.Frame.Shade?.none)
            Text("White").tag(ExportOptions.Frame.Shade?.some(.white))
            Text("Black").tag(ExportOptions.Frame.Shade?.some(.black))
        }
        if let frame = preset.options.frame {
            LabeledContent("Frame Width") {
                HStack {
                    Slider(value: Binding(
                        get: { frame.width },
                        set: { value in edit { $0.options.frame?.width = value } }
                    ), in: ExportOptions.Frame.widthRange, step: 0.5)
                    Text(verbatim: frame.width.formatted(.number.precision(.fractionLength(0...1))) + " %")
                        .monospacedDigit()
                        .frame(width: 48, alignment: .trailing)
                }
            }
            .help("Each side's width, as a share of the picture's long edge. The frame is added outside the size above.")
        }
    }

    // MARK: Location

    @ViewBuilder
    private var locationRows: some View {
        Picker("Save To", selection: Binding(get: { locationKind }, set: setLocationKind)) {
            Text("Next to the Original").tag(LocationKind.nextToOriginal)
            Text("Folder Chosen When Exporting").tag(LocationKind.chosen)
            Text("Fixed Folder").tag(LocationKind.fixed)
        }
        if case .folder(let path) = preset.location.base {
            unlabeled {
                HStack {
                    Text(verbatim: path.isEmpty ? "" : (path as NSString).abbreviatingWithTildeInPath)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.head)
                    if path.isEmpty { Text("No folder chosen").foregroundStyle(.secondary) }
                    Spacer()
                    Button("Choose…") { model.chooseFixedFolder(for: preset.id) }
                }
            }
        }
        if locationKind == .nextToOriginal {
            Text("Not for photos in Immich libraries or on cards. The folder is never scanned, so exports stay out of your library.")
                .font(.caption)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
        LabeledContent("Subfolder") {
            HStack(spacing: 4) {
                TextField("Subfolder", text: binding(\.location.subfolder), prompt: Text("none"))
                    .labelsHidden()
                TokenMenu(tokens: ExportTemplate.folderTokens) { token in edit { $0.location.subfolder += token } }
            }
        }
        if let problem = subfolderProblem {
            Label(problem, systemImage: "exclamationmark.triangle.fill")
                .font(.caption)
                .foregroundStyle(.orange)
        }
    }

    private var subfolderProblem: String? {
        if locationKind == .nextToOriginal, preset.location.subfolder.trimmingCharacters(in: .whitespaces).isEmpty {
            return String(localized: "Next to the original needs a subfolder, so nothing is written beside the originals themselves.")
        }
        switch ExportTemplate.problem(inFolder: preset.location.subfolder) {
        case .absolute?, .relativeStep?: return String(localized: "A subfolder stays inside its folder: no “..”, no “/” at the start.")
        case .emptyPart?: return String(localized: "A folder in the path has no name.")
        case nil: return nil
        }
    }

    /// The example's folder, short: "Shoot/export/" next to the original,
    /// else the whole path with ~ for home.
    static func display(_ folder: URL, preset: ExportPreset) -> String {
        if preset.location.base == .nextToOriginal {
            let depth = (ExportTemplate.expandFolder(preset.location.subfolder, .init(name: "")) ?? []).count + 1
            return "…/" + folder.pathComponents.suffix(depth).joined(separator: "/") + "/"
        }
        return (folder.path(percentEncoded: false) as NSString).abbreviatingWithTildeInPath + "/"
    }
}

/// Inserts a token at the end of a template field.
private struct TokenMenu: View {
    let tokens: [String]
    let insert: (String) -> Void

    var body: some View {
        Menu {
            ForEach(tokens, id: \.self) { token in
                Button(token) { insert(token) }
            }
        } label: {
            Image(systemName: "curlybraces")
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .fixedSize()
        .help("Insert a token")
        .accessibilityLabel(Text("Insert a token"))
    }
}

/// A number field that hands over every valid number as it is typed, so the
/// Export button never reads a value still waiting for Return, and that can
/// be emptied on the way to a new number without snapping back.
private struct IntegerField: View {
    let value: Int
    let onChange: (Int) -> Void
    @State private var text = ""

    var body: some View {
        TextField(text: $text) { EmptyView() }
            .labelsHidden()
            .multilineTextAlignment(.trailing)
            .frame(width: 64)
            .onAppear { text = String(value) }
            .onChange(of: text) { _, new in
                if let number = Int(new.filter(\.isNumber)), number > 0, number != value { onChange(number) }
            }
            .onChange(of: value) { _, new in
                if Int(text.filter(\.isNumber)) != new { text = String(new) }
            }
    }
}

// MARK: - The group editor

private struct ExportGroupEditor: View {
    let model: ExportModel
    let group: ExportPresetGroup

    var body: some View {
        Form {
            Section {
                TextField("Name", text: Binding(get: { current.name }, set: { name in
                    var copy = current
                    copy.name = name
                    model.update(copy)
                }))
            }
            Section("Presets in This Group") {
                ForEach(model.presets.presets) { preset in
                    Toggle(preset.name, isOn: Binding(
                        get: { current.members.contains(preset.id) },
                        set: { isMember in setMember(preset.id, isMember) }
                    ))
                }
            }
            Section {
                Text("A group points at its presets: change one, and every group it is in changes with it. Its checkbox in the list ticks all of them at once.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .formStyle(.grouped)
    }

    private var current: ExportPresetGroup { model.presets.group(group.id) ?? group }

    /// Members kept in the list's order.
    private func setMember(_ id: UUID, _ isMember: Bool) {
        var copy = current
        var members = Set(copy.members)
        if isMember { members.insert(id) } else { members.remove(id) }
        copy.members = model.presets.presets.map(\.id).filter(members.contains)
        model.update(copy)
    }
}

// MARK: - The summary

private struct ExportSummaryBar: View {
    let model: ExportModel

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if model.needsChosenFolder {
                HStack {
                    Text("Export To").font(.headline)
                    if let folder = model.chosenFolder {
                        Text(verbatim: (folder.path(percentEncoded: false) as NSString).abbreviatingWithTildeInPath)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                            .truncationMode(.head)
                    } else {
                        Text("No folder chosen").foregroundStyle(.secondary)
                    }
                    Spacer()
                    Button("Choose…") { model.chooseExportFolder() }
                }
            }
            HStack(alignment: .bottom, spacing: 12) {
                VStack(alignment: .leading, spacing: 4) {
                    status
                }
                Spacer(minLength: 8)
                if model.isPlanning { ProgressView().controlSize(.small) }
                Button("Cancel") { model.isPresenting = false }
                    .keyboardShortcut(.cancelAction)
                Button("Export") { model.start() }
                    .keyboardShortcut(.defaultAction)
                    .disabled(!canExport)
            }
        }
        .padding(16)
    }

    private var canExport: Bool {
        !model.isPlanning && !model.isRunning && (model.plan?.outputs.isEmpty == false)
    }

    @ViewBuilder
    private var status: some View {
        let ticked = model.presets.checkedPresets
        if ticked.isEmpty {
            Text("Tick one or more presets to export with.")
                .foregroundStyle(.secondary)
        } else if model.planFailed {
            Label("The folders couldn't be checked against your library.", systemImage: "exclamationmark.triangle.fill")
                .foregroundStyle(.orange)
        } else if let plan = model.plan {
            Text("Photos and clips: \(model.targets.count) · Presets: \(ticked.count) · Files: \(plan.outputs.count)")
                .font(.callout.weight(.medium))
            Text(verbatim: whereLine(ticked))
                .font(.callout)
                .foregroundStyle(.secondary)
                .lineLimit(2)
            ForEach(Array(model.skipLines(plan).prefix(3)), id: \.self) { line in
                Label(line, systemImage: "exclamationmark.triangle.fill")
                    .font(.caption)
                    .foregroundStyle(.orange)
                    .lineLimit(1)
            }
            Text("Existing files are never replaced; a number is added to the name instead.")
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }

    /// Where the files go, once per distinct place.
    private func whereLine(_ presets: [ExportPreset]) -> String {
        var places: [String] = []
        for preset in presets {
            let sub = preset.location.subfolder.trimmingCharacters(in: .whitespaces)
            let place: String
            switch preset.location.base {
            case .nextToOriginal:
                place = String(localized: "next to each original, in “\(sub)”")
            case .chosenWhenExporting:
                let folder = model.chosenFolder.map { ($0.path(percentEncoded: false) as NSString).abbreviatingWithTildeInPath }
                    ?? String(localized: "the folder chosen above")
                place = sub.isEmpty ? folder : folder + "/" + sub
            case .folder(let path):
                let folder = (path as NSString).abbreviatingWithTildeInPath
                place = sub.isEmpty ? folder : folder + "/" + sub
            }
            if !places.contains(place) { places.append(place) }
        }
        return places.joined(separator: "; ")
    }
}
