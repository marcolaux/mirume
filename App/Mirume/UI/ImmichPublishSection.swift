import AppKit
import MirumeCoordinator
import MirumeDB
import SwiftUI

/// Settings ▸ Immich ▸ Edited Photos: publishing renders of edited photos to
/// a folder Immich indexes, stacked with their originals. Off until a folder
/// is chosen that passes every check; turning it off deletes nothing.
struct ImmichPublishSection: View {
    let service: ImmichPublishService

    @State private var confirmingRemoval = false
    @State private var removalCount = 0

    var body: some View {
        Section {
            Toggle("Publish edited photos to Immich", isOn: Binding(
                get: { service.isEnabled }, set: { service.isEnabled = $0 }))

            LabeledContent("Edits Folder") {
                HStack {
                    Text(service.editsRoot?.path ?? String(localized: "Not chosen"))
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.head)
                    Button("Choose…") { chooseFolder() }
                    if service.editsRoot != nil {
                        Button("Clear") { service.clearEditsRoot() }
                    }
                }
            }

            if let problem = rootProblemText {
                Label(problem, systemImage: "exclamationmark.triangle.fill")
                    .font(.callout)
                    .foregroundStyle(.orange)
            }
            registrationRow

            Picker("Render Format", selection: Binding(
                get: { service.format }, set: { service.format = $0 })) {
                Text("HEIC").tag(ImmichEditPublisher.Format.heic)
                Text("JPEG").tag(ImmichEditPublisher.Format.jpeg)
            }

            statusRow

            HStack {
                Button("Publish Now") { service.publishNow() }
                    .disabled(!service.isEnabled || !service.isReady || service.status.pending == 0)
                Toggle("Pause", isOn: Binding(get: { service.isPaused }, set: { service.isPaused = $0 }))
                    .toggleStyle(.button)
                Spacer()
                Button("Remove Published Renders…") {
                    Task {
                        await service.refreshCount()
                        removalCount = service.publishedCount
                        confirmingRemoval = true
                    }
                }
                .disabled(service.publishedCount == 0)
            }
        } header: {
            Text("Edited Photos")
        } footer: {
            Text("Renders are new files named like IMG_0001__edit.heic, written only into the edits folder, which Immich scans as an external library and stacks with the original. Your originals are never changed. Turning this off stops new renders and removes nothing.")
                .font(.caption)
                .foregroundStyle(.secondary)
        }
        .confirmationDialog(
            removalCount == 1 ? "Remove 1 published render?" : "Remove \(removalCount) published renders?",
            isPresented: $confirmingRemoval, titleVisibility: .visible
        ) {
            Button("Remove", role: .destructive) {
                Task {
                    _ = await service.removeAllPublished()
                    await service.refreshCount()
                }
            }
        } message: {
            Text("Only the render files Mirume published are deleted. Immich will drop them from its timeline. Your originals are not touched.")
        }
        .task { await service.refreshCount() }
    }

    // MARK: Rows

    @ViewBuilder
    private var registrationRow: some View {
        if service.editsRoot != nil, service.rootProblem == nil {
            switch service.registration {
            case .verified(_, let name):
                Label("Registered in Immich: \(name)", systemImage: "checkmark.circle.fill")
                    .font(.callout)
                    .foregroundStyle(.green)
            case .checking:
                Label("Checking with the server…", systemImage: "hourglass")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            case .notRegistered:
                HStack {
                    Label("This folder isn’t one of the server’s library paths. Add it to an external library in Immich.",
                          systemImage: "exclamationmark.triangle.fill")
                        .font(.callout)
                        .foregroundStyle(.orange)
                    Button("Check Again") { service.refresh() }
                }
            case .needsConfirmation:
                Toggle("I added this folder to an Immich external library", isOn: Binding(
                    get: { service.confirmedRegistered }, set: { service.confirmedRegistered = $0 }))
                    .help("This API key can’t list libraries, so Mirume can’t check for you.")
            case .unmapped:
                Label("No path mapping covers this folder. Add the library under External Libraries first.",
                      systemImage: "exclamationmark.triangle.fill")
                    .font(.callout)
                    .foregroundStyle(.orange)
            case .unknown:
                EmptyView()
            }
        }
    }

    private var statusRow: some View {
        let status = service.status
        return VStack(alignment: .leading, spacing: 2) {
            Text(summary(status)).font(.callout)
            if status.notStacked > 0 {
                Text(status.notStacked == 1
                     ? "1 render isn’t stacked: its original is already in another stack."
                     : "\(status.notStacked) renders aren’t stacked: their originals are already in other stacks.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
            if let error = status.lastError {
                Text(error).font(.caption).foregroundStyle(.red).lineLimit(3)
            }
        }
    }

    private func summary(_ status: ImmichEditPublisher.Status) -> String {
        if let name = status.currentName { return String(localized: "Publishing \(name)…") }
        if !service.isEnabled { return String(localized: "Off") }
        if !service.isReady { return String(localized: "Waiting for a verified edits folder") }
        if service.isPaused { return String(localized: "Paused: \(status.published) published, \(status.pending) pending") }
        return String(localized: "\(status.published) published, \(status.pending) pending")
    }

    private var rootProblemText: String? {
        switch service.rootProblem {
        case .none: nil
        case .insideSourceRoot: String(localized: "This folder is inside one of your library’s source folders. Choose another.")
        case .containsSourceRoot: String(localized: "This folder contains one of your library’s source folders. Choose another.")
        case .insideAppData: String(localized: "This folder is inside Mirume’s own data. Choose another.")
        case .notAFolder: String(localized: "This folder doesn’t exist.")
        case .notWritable: String(localized: "This folder isn’t writable.")
        }
    }

    private func chooseFolder() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.canCreateDirectories = true
        panel.allowsMultipleSelection = false
        panel.prompt = String(localized: "Choose")
        panel.message = String(localized: "Choose the folder Immich scans as an external library for edited photos.")
        guard panel.runModal() == .OK, let url = panel.url else { return }
        service.setEditsRoot(url)
    }
}
