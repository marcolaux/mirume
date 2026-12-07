import MirumeCoordinator
import MirumeCore
import MirumeDB
import SwiftUI

/// The window's card-import band (PLAN.md, "Card importer and Move"): a
/// running import's progress, and afterwards how it ended. Window-wide
/// (§3.4): an import goes on whichever tab or pane the user turns to. The
/// controls that start one belong to the pane browsing the card
/// (`CardImportControls`).
///
/// A root read from the model inside `body`, like the other bottom bands, so it
/// stays live inside its `NSHostingView`.
struct CardImportAccessory: View {
    let workspace: WorkspaceController

    private var model: LibraryProjectModel { workspace.project }

    var body: some View {
        if let activity = model.cardImport {
            if activity.isRunning {
                progress(activity.progress)
            } else {
                result(activity)
            }
        }
    }

    // MARK: - During

    private func progress(_ progress: CardImporter.Progress) -> some View {
        HStack(spacing: 12) {
            ProgressView(
                value: Double(progress.bytesDone),
                total: Double(max(progress.bytesTotal, 1))
            )
            .frame(width: 160)
            Text("Importing \(progress.framesDone) of \(progress.framesTotal)")
                .monospacedDigit()
            Text(
                "\(progress.bytesDone.formatted(.byteCount(style: .file))) of \(progress.bytesTotal.formatted(.byteCount(style: .file)))"
            )
            .monospacedDigit()
            .foregroundStyle(.secondary)
            Spacer(minLength: 8)
            Button("Stop", action: model.cancelCardImport)
                .controlSize(.small)
        }
        .font(.callout)
        .padding(.horizontal, 14)
        .padding(.vertical, 9)
        .background(.bar)
        .overlay(alignment: .top) { Divider() }
    }

    // MARK: - After

    private func result(_ activity: LibraryProjectModel.CardImportActivity) -> some View {
        HStack(spacing: 8) {
            Image(systemName: activity.isClean ? "checkmark.circle.fill" : "exclamationmark.triangle.fill")
                .foregroundStyle(activity.isClean ? Color.green : Color.orange)
                .accessibilityLabel(activity.isClean ? Text("Done") : Text("Warning"))
            Text(activity.message)
                .lineLimit(2)
            Spacer(minLength: 8)
            Button("Close", systemImage: "xmark", action: model.dismissCardImportResult)
                .labelStyle(.iconOnly)
                .buttonStyle(.borderless)
                .controlSize(.small)
                .foregroundStyle(.secondary)
                .help("Hide this bar")
        }
        .font(.callout)
        .padding(.horizontal, 14)
        .padding(.vertical, 9)
        .background(.bar)
        .overlay(alignment: .top) { Divider() }
    }
}

/// The strip under a pane's grid that makes it an importer: where the copies
/// go, how they are arranged, and the one button. Shown at the foot of the
/// pane whose selected tab is on a card (`LeafCardBarRoot`); the card, the
/// selection and the button are that tab's, the preset and the destination
/// the project's.
struct CardImportControls: View {
    let tab: WorkspaceTabModel

    private var model: LibraryProjectModel { tab.project }

    @State private var showsScheme = false

    var body: some View {
        controls
    }

    private var controls: some View {
        HStack(spacing: 12) {
            Button {
                model.chooseImportDestination()
            } label: {
                Label(
                    model.importDestination?.lastPathComponent ?? String(localized: "Choose Folder…"),
                    systemImage: "folder"
                )
                .lineLimit(1)
            }
            .help(model.importDestination?.path(percentEncoded: false) ?? String(localized: "Choose where the imported photos are copied to."))

            // The scheme states itself as a real path rather than as two menus:
            // what you will get is the thing being chosen, and one button still
            // fits when the sidebar and inspector leave the grid narrow.
            Button {
                showsScheme = true
            } label: {
                Label {
                    Text(verbatim: examplePath)
                        .lineLimit(1)
                        .truncationMode(.middle)
                } icon: {
                    Image(systemName: "folder.badge.gearshape")
                }
            }
            .help("Choose how the copies are arranged in that folder.")
            .popover(isPresented: $showsScheme, arrowEdge: .top) { scheme }

            Spacer(minLength: 8)

            let count = tab.cardImportCount
            if tab.items.isEmpty {
                // Still being read: nothing to offer, and nothing to claim.
                EmptyView()
            } else if count == 0 {
                Text("Already imported")
                    .foregroundStyle(.secondary)
                    .fixedSize()
            } else {
                // A session has nothing to eject: its folders stay where
                // they are, and the row is cleared by hand.
                if !tab.isOnImportSession {
                    Toggle("Eject after import", isOn: ejects)
                        .toggleStyle(.checkbox)
                        .fixedSize()
                        .help("Ejects the card once every photo has been copied and checked. A run with problems leaves it in.")
                }
                Button(tab.selection.isEmpty ? "Import All (\(count))" : "Import Selected (\(count))") {
                    tab.startCardImport()
                }
                .buttonStyle(.borderedProminent)
                .fixedSize()
            }
        }
        .controlSize(.small)
        .font(.callout)
        .padding(.horizontal, 14)
        .padding(.vertical, 8)
        .background(.bar)
        .overlay(alignment: .top) { Divider() }
    }

    private var scheme: some View {
        VStack(alignment: .leading, spacing: 12) {
            Picker("Folders", selection: folders) {
                Text("Straight into the folder").tag(ImportPreset.Folders.none)
                Text("By day").tag(ImportPreset.Folders.day)
                Text("By year and day").tag(ImportPreset.Folders.yearAndDay)
                Text("By year, month and day").tag(ImportPreset.Folders.yearMonthDay)
                Divider()
                Text("Custom").tag(ImportPreset.Folders.custom)
            }

            if model.importPreset.folders == .custom {
                VStack(alignment: .leading, spacing: 6) {
                    HStack(spacing: 8) {
                        TextField("Folder pattern", text: pattern)
                            .textFieldStyle(.roundedBorder)
                            .labelsHidden()
                        Menu("Insert") {
                            Button("Year") { model.importPreset.folderPattern += "{year}" }
                            Button("Month") { model.importPreset.folderPattern += "{month}" }
                            Button("Day") { model.importPreset.folderPattern += "{day}" }
                        }
                        .fixedSize()
                    }
                    Text("A / starts a new folder. Anything else stays as you typed it, such as a shoot name.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }

            Picker("Names", selection: names) {
                Text("Original names").tag(ImportPreset.Names.original)
                Text("Date and original name").tag(ImportPreset.Names.datePrefix)
            }

            Divider()

            LabeledContent("Example") {
                Text(verbatim: examplePath)
                    .lineLimit(2)
                    .truncationMode(.middle)
                    .multilineTextAlignment(.trailing)
            }
        }
        .padding(16)
        .frame(width: 380)
    }

    /// Where the first photo on screen would land, with the destination left
    /// off: the button beside this already names it.
    private var examplePath: String {
        let item = tab.items.first
        let filename = item?.filename ?? "P1000001.JPG"
        let stem = String(filename.prefix { $0 != "." })
        let date = item?.captureDate?.date ?? Date()
        let preset = model.importPreset
        let file = preset.baseName(stem: stem, date: date) + filename.dropFirst(stem.count)
        let folder = preset.subfolder(for: date)
        return folder.isEmpty ? file : "\(folder)/\(file)"
    }

    private var folders: Binding<ImportPreset.Folders> {
        Binding(get: { model.importPreset.folders }, set: { model.importPreset.folders = $0 })
    }

    private var names: Binding<ImportPreset.Names> {
        Binding(get: { model.importPreset.names }, set: { model.importPreset.names = $0 })
    }

    private var ejects: Binding<Bool> {
        Binding(get: { model.ejectsAfterImport }, set: { model.ejectsAfterImport = $0 })
    }

    private var pattern: Binding<String> {
        Binding(get: { model.importPreset.folderPattern }, set: { model.importPreset.folderPattern = $0 })
    }
}

/// How a run ended, in words: the bar says it, and so does the notification.
extension LibraryProjectModel.CardImportActivity {
    var isClean: Bool {
        guard refusal == nil, let summary else { return false }
        return summary.failures.isEmpty && !summary.cardRemoved && !summary.wasCancelled
    }

    var message: String {
        if let refusal { return Self.message(for: refusal) }
        guard let summary else {
            // Stopped before the run could report: what it finished is kept.
            return String(localized: "Import stopped. Everything already copied is kept.")
        }
        if summary.cardRemoved {
            if cardID == nil {
                return String(localized: "A folder of the import session went away. \(summary.framesCopied) photos were copied and are kept.")
            }
            return String(localized: "The card was removed. \(summary.framesCopied) photos were copied and are kept.")
        }
        if let first = summary.failures.first {
            return String(localized: "\(summary.framesCopied) photos copied, \(summary.failures.count) files failed. First: \(first.filename)")
        }
        if summary.wasCancelled {
            return String(localized: "Import stopped. \(summary.framesCopied) photos were copied and are kept.")
        }
        if summary.framesSkipped > 0 {
            return String(localized: "\(summary.framesCopied) photos copied and checked, \(summary.framesSkipped) were already imported.")
        }
        return String(localized: "\(summary.framesCopied) photos copied and checked.")
    }

    private static func message(for refusal: CardImporter.Refusal) -> String {
        switch refusal {
        case .destination(.onCard):
            String(localized: "Nothing was copied: photos can’t be imported onto a card.")
        case .destination(.insideImmichMedia):
            String(localized: "Nothing was copied: Immich manages that folder itself.")
        case .destination(.insideAppData):
            String(localized: "Nothing was copied: that folder holds the app’s own data.")
        case .destination(.insideExportFolder):
            String(localized: "Nothing was copied: that folder holds exports, which are never scanned.")
        case .destination(.insideImportSession):
            String(localized: "Nothing was copied: the import session reads from that folder. Choose one outside it.")
        case .sourceUnavailable:
            String(localized: "Nothing was copied: the import session’s folders can’t be reached. Is the disk connected?")
        case .wrongCard:
            String(localized: "Nothing was copied: a different card is in the slot now.")
        case .destinationUnreachable:
            String(localized: "Nothing was copied: the folder could not be reached.")
        case .notEnoughSpace(let needed, let available):
            String(localized: "Nothing was copied: this needs \(needed.formatted(.byteCount(style: .file))), and that disk has \(available.formatted(.byteCount(style: .file))) free.")
        }
    }
}
