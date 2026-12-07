import MirumeCore
import MirumeDB
import SwiftUI

// Copy/paste adjustments, styles, and the sheets they open.

/// `Edit ▸ Copy Adjustments` (⇧⌘C), `Paste Adjustments` (⇧⌘V) and
/// `Paste Adjustments Selectively…` (⌥⇧⌘V), the Lightroom and Capture One keys.
///
/// Copy takes the whole recipe; the paste decides which tools to use. A plain
/// paste uses the tools chosen last time (everything but crop and rotation
/// until someone chooses otherwise), so pasting down a shoot is one key per
/// frame, or one for the whole selection.
struct AdjustmentCommands: View {
    let commands: CommandSource
    private var develop: DevelopModel? { commands.develop }
    private var clipboard: AdjustmentClipboard { .shared }

    var body: some View {
        let targets = develop?.commandTargets ?? []
        let singleTargetLocked = targets.count == 1 && develop?.isAssetLockedByOther(targets[0]) == true
        Button("Copy Adjustments") {
            guard let first = targets.first else { return }
            develop?.copyAdjustments(from: first)
        }
        .keyboardShortcut("c", modifiers: [.command, .shift])
        .disabled(targets.count != 1 || !commands.libraryWindowIsKey)

        Button(targets.count > 1 ? String(localized: "Paste Adjustments to \(targets.count) Photos")
                                 : String(localized: "Paste Adjustments")) {
            develop?.pasteAdjustments(to: targets, tools: clipboard.pasteTools)
        }
        .keyboardShortcut("v", modifiers: [.command, .shift])
        .disabled(targets.isEmpty || singleTargetLocked || clipboard.recipe == nil || !commands.libraryWindowIsKey)

        Button("Paste Adjustments Selectively…") {
            develop?.choosingPasteFor = targets
        }
        .keyboardShortcut("v", modifiers: [.command, .shift, .option])
        .disabled(targets.isEmpty || singleTargetLocked || clipboard.recipe == nil || !commands.libraryWindowIsKey)

        Button("Import Styles…") {
            if let develop { StyleFiles.importWithPanel(into: develop) }
        }
        .disabled(develop == nil || !commands.libraryWindowIsKey)
    }
}

/// The develop sheets, presented over the whole window so they work whether
/// or not the inspector is open.
struct DevelopSheets: ViewModifier {
    @Environment(DevelopModel.self) private var develop

    func body(content: Content) -> some View {
        content.sheet(isPresented: Binding(
            get: { develop.choosingPasteFor != nil },
            set: { if !$0 { develop.choosingPasteFor = nil } }
        )) {
            PasteChooser(targets: develop.choosingPasteFor ?? [])
        }
        .sheet(isPresented: Binding(
            get: { develop.exportingLUT },
            set: { if !$0 { develop.exportingLUT = false } }
        )) {
            ExportLUTSheet { develop.exportingLUT = false }
        }
    }
}

/// The paste sheet, starting from the tools chosen last time.
private struct PasteChooser: View {
    let targets: [AssetID]
    @Environment(DevelopModel.self) private var develop
    @State private var selection = AdjustmentClipboard.shared.pasteTools

    var body: some View {
        let available = Set(AdjustmentClipboard.shared.recipe?.tools ?? [])
        PasteAdjustmentsSheet(
            available: available,
            selection: $selection,
            targetCount: targets.count,
            onApply: {
                let tools = selection.intersection(available)
                AdjustmentClipboard.shared.pasteTools = selection
                develop.pasteAdjustments(to: targets, tools: tools)
                develop.choosingPasteFor = nil
            },
            onCancel: { develop.choosingPasteFor = nil }
        )
    }
}

// MARK: - Styles

/// Capture One's "Styles and Presets" and "Saved Adjustments", in one tool:
/// the copied adjustments with Copy and Apply, the user's styles to apply on
/// top of an edit, and Save Style… from the current one.
struct StylesTool: View {
    @Environment(DevelopModel.self) private var develop
    @State private var savingStyle = false

    var body: some View {
        ToolSection(title: "Styles & Adjustments", id: "styles") {
            HStack {
                Button("Copy") {
                    if let id = develop.target?.id { develop.copyAdjustments(from: id) }
                }
                .help("Copy this photo's adjustments (⇧⌘C)")
                Button("Apply…") { develop.choosingPasteFor = develop.commandTargets }
                    .disabled(AdjustmentClipboard.shared.recipe == nil || develop.isEditBlocked)
                    .help("Choose which copied adjustments to apply (⌥⇧⌘V)")
                Spacer()
                Button("Save Style…") { savingStyle = true }
                    .disabled(develop.recipe.isIdentity)
                Menu {
                    Button("Import Styles…") { StyleFiles.importWithPanel(into: develop) }
                } label: {
                    Image(systemName: "ellipsis.circle")
                }
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()
                .help("More style actions")
                .accessibilityLabel(Text("More style actions"))
            }
            .controlSize(.small)

            if develop.styles.isEmpty {
                Text("No styles yet. Save one from an edit you like.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            } else {
                VStack(alignment: .leading, spacing: 1) {
                    ForEach(develop.styles) { style in
                        StyleRow(style: style)
                    }
                }
            }
        }
        .sheet(isPresented: $savingStyle) {
            SaveStyleSheet(available: Set(develop.recipe.tools)) { name, tools in
                develop.saveStyle(named: name, tools: tools)
                savingStyle = false
            } onCancel: {
                savingStyle = false
            }
        }
    }
}

private struct StyleRow: View {
    let style: EditStyle
    @Environment(DevelopModel.self) private var develop
    @State private var hovering = false

    var body: some View {
        Button {
            develop.applyStyle(style, to: develop.commandTargets)
        } label: {
            HStack {
                Text(verbatim: style.name)
                Spacer()
                Text(verbatim: style.recipe.tools.map(\.title).joined(separator: ", "))
                    .font(.caption)
                    .foregroundStyle(.tertiary)
                    .lineLimit(1)
            }
            .padding(.horizontal, 6)
            .padding(.vertical, 4)
            .background(hovering ? AnyShapeStyle(.quaternary) : AnyShapeStyle(.clear), in: RoundedRectangle(cornerRadius: 5))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(develop.isEditBlocked)
        .onHover { hovering = $0 }
        .help("Apply this style on top of the current adjustments")
        .contextMenu {
            Button("Export Style…") { StyleFiles.export(style, develop: develop) }
            Button("Delete Style", role: .destructive) { develop.deleteStyle(style) }
        }
    }
}

/// Name a style and choose which of the current adjustments it carries.
private struct SaveStyleSheet: View {
    let available: Set<EditRecipe.Tool>
    let onSave: (String, Set<EditRecipe.Tool>) -> Void
    let onCancel: () -> Void

    @State private var name = ""
    @State private var selection: Set<EditRecipe.Tool>

    init(available: Set<EditRecipe.Tool>, onSave: @escaping (String, Set<EditRecipe.Tool>) -> Void,
         onCancel: @escaping () -> Void) {
        self.available = available
        self.onSave = onSave
        self.onCancel = onCancel
        // Crop and white balance are about one picture, not a look.
        _selection = State(initialValue: available.subtracting([.geometry, .whiteBalance]))
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Save Style").font(.headline)
            TextField("Name", text: $name)
                .textFieldStyle(.roundedBorder)
            ScrollView {
                VStack(alignment: .leading, spacing: 8) {
                    ForEach(EditRecipe.Tool.allCases.filter(available.contains), id: \.self) { tool in
                        Toggle(tool.title, isOn: Binding(
                            get: { selection.contains(tool) },
                            set: { on in if on { selection.insert(tool) } else { selection.remove(tool) } }))
                            .toggleStyle(.checkbox)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(maxHeight: 340)
            Divider()
            HStack {
                Spacer()
                Button("Cancel", role: .cancel, action: onCancel)
                    .keyboardShortcut(.cancelAction)
                Button("Save") { onSave(name.trimmingCharacters(in: .whitespaces), selection) }
                    .keyboardShortcut(.defaultAction)
                    .disabled(name.trimmingCharacters(in: .whitespaces).isEmpty || selection.isEmpty)
            }
        }
        .padding(20)
        .frame(width: 300)
    }
}
