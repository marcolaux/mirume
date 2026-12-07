import AppKit
import MirumeCoordinator
import MirumeDB
import SwiftUI

/// Settings ▸ Immich: the account, where its files are on this Mac, and sync.
///
/// In the order someone sets them up: a server and a key; then Immich's media
/// folder, where it keeps everything it imported, every user in a folder of
/// their own; then any external libraries, folders Immich indexes in place;
/// then sync, and publishing. Nothing here changes a photo on the server: the
/// writes this app makes are album commands, issued from the grid and the
/// sidebar, and publishing's render files — neither touches an original.
///
/// One line per thing wherever it fits. The long explanations are behind ⓘ
/// buttons rather than under every section, and the pane has a fixed height
/// and scrolls: a list of external libraries has no natural end.
struct ImmichSettingsPane: View {
    let service: ImmichService
    let publishing: ImmichPublishService
    /// Only for its name: "Add to Mirume" adds to the active library
    /// window's project, and says which one. Nil when no library window is open.
    let project: ProjectSession?

    @State private var serverURL = ""
    @State private var apiKey = ""
    @State private var connection: ImmichService.ConnectionResult?
    @State private var connectionError: String?
    @State private var isTesting = false
    @State private var isSaving = false

    @State private var rows: [MappingRow] = []
    @State private var mappingsDirty = false
    @State private var mappingsError: String?
    @State private var mediaError: String?
    @State private var isSettingMedia = false

    @AppStorage(AppSettings.Key.immichPreviewThumbnails) private var usesPreviews = true

    /// The removal being confirmed: what the dialog names, captured when it
    /// opens so the dialog never reads a value cleared under it.
    private struct PendingRemoval {
        var host: String
        var externalFolders: [String]
    }
    @State private var pendingRemoval: PendingRemoval?
    @State private var isRemoving = false
    @State private var removeError: String?

    var body: some View {
        Form {
            accountSection
            if service.hasAccount {
                mediaFolderSection
                externalLibrariesSection
                syncSection
                ImmichPublishSection(service: publishing)
                removeAccountSection
            }
        }
        .formStyle(.grouped)
        .confirmationDialog(
            pendingRemoval.map { String(localized: "Remove the Immich account “\($0.host)”?") } ?? "",
            isPresented: Binding(
                get: { pendingRemoval != nil },
                set: { if !$0 { pendingRemoval = nil } }
            ),
            titleVisibility: .visible,
            presenting: pendingRemoval
        ) { _ in
            Button("Remove Account", role: .destructive) { removeAccount() }
            Button("Cancel", role: .cancel) {}
        } message: { pending in
            Text(Self.removalMessage(externalFolders: pending.externalFolders))
        }
        .frame(width: 560, height: 520)
        // Here, on the Form, not on the section: a grouped Form hands a
        // section's modifiers to each of its rows, so `onAppear` there ran
        // once per mapping, rebuilt the rows with new identities, which then
        // "appeared" again — and the list never settled long enough to show.
        .onAppear {
            loadAccount()
            loadMappings()
        }
        .onChange(of: service.mappings) { _, _ in loadMappings() }
        .task(id: service.hasAccount) {
            if service.hasAccount { await service.refreshFolderFacts() }
        }
    }

    // MARK: - Account

    private var accountSection: some View {
        Section {
            TextField("Server", text: $serverURL, prompt: Text("https://photos.example.com"))
                .textContentType(.URL)
                .autocorrectionDisabled()
                .onSubmit { if !serverURL.isEmpty && !apiKey.isEmpty && !isSaving { save() } }
            SecureField("API Key", text: $apiKey, prompt: Text(service.hasAccount ? "Stored in the Keychain" : "From Immich ▸ Account Settings ▸ API Keys"))
                .onSubmit { if !serverURL.isEmpty && !apiKey.isEmpty && !isSaving { save() } }

            HStack {
                if let connection {
                    Label {
                        Text(connection.isAdmin
                            ? "Immich \(connection.version), \(connection.userName), admin key"
                            : "Immich \(connection.version), \(connection.userName)")
                            .lineLimit(1)
                    } icon: {
                        Image(systemName: "checkmark.circle.fill").foregroundStyle(.green)
                    }
                    .font(.callout)
                } else if let connectionError {
                    Label(connectionError, systemImage: "exclamationmark.triangle.fill")
                        .font(.callout)
                        .foregroundStyle(.red)
                        .lineLimit(2)
                }
                Spacer()
                if isTesting || isSaving { ProgressView().controlSize(.small) }
                Button("Test") { test() }
                    .disabled(serverURL.isEmpty || apiKey.isEmpty || isTesting)
                Button(service.hasAccount ? "Update" : "Add Account") { save() }
                    .disabled(serverURL.isEmpty || apiKey.isEmpty || isSaving)
            }
        } header: {
            SectionHeader("Account") {
                Text("A read-only key is enough to browse: asset.read, asset.view, album.read, tag.read and server.about. Managing albums also needs album.create, album.update, album.delete, albumAsset.create and albumAsset.delete — and asset.share for photos that are not yours. An admin key additionally lets Mirume read where your external libraries are on the server.")
            }
        }
    }

    // MARK: - Removing the account

    /// On its own line at the foot of the pane, never beside Update: Return
    /// fires Update here, and a destructive button must not sit where the
    /// default action is expected. No toggle for the media folder: that offer
    /// is made in the library window, where the model that can remove a
    /// source undoably lives (docs/PROJECTS-AND-ACCOUNT-PLAN.md, D4).
    private var removeAccountSection: some View {
        Section {
            HStack {
                if let removeError {
                    Label(removeError, systemImage: "exclamationmark.triangle.fill")
                        .font(.callout)
                        .foregroundStyle(.red)
                        .lineLimit(2)
                }
                Spacer()
                if isRemoving { ProgressView().controlSize(.small) }
                Button("Remove Account…", role: .destructive) { confirmRemoval() }
                    .disabled(isRemoving)
            }
        }
    }

    private func confirmRemoval() {
        guard let account = service.account else { return }
        removeError = nil
        let host = URL(string: account.serverURL)?.host() ?? account.serverURL
        Task {
            let external = await service.externalSourceNames()
            pendingRemoval = PendingRemoval(host: host, externalFolders: external)
        }
    }

    private func removeAccount() {
        isRemoving = true
        Task {
            defer { isRemoving = false }
            var failure: String?
            do {
                try await service.removeAccount()
            } catch {
                failure = error.localizedDescription
            }
            if service.hasAccount {
                removeError = failure
            } else {
                // Back to the empty "Add Account" state whenever the account
                // is gone — including when only its Keychain item was left
                // behind. That message goes on the account's own line: this
                // section leaves with the account.
                serverURL = ""
                apiKey = ""
                connection = nil
                connectionError = failure
            }
        }
    }

    static func removalMessage(externalFolders: [String]) -> String {
        let mirror = String(localized: "The mirror on this Mac (albums, the bin, Immich’s metadata) is deleted. Nothing on the server changes, and no file on disk is touched.")
        guard let first = externalFolders.first else { return mirror }
        let others = externalFolders.count - 1
        let folders = switch others {
        case 0: String(localized: "“\(first)” stays in the library as an ordinary folder.")
        case 1: String(localized: "“\(first)” and 1 other folder stay in the library as ordinary folders.")
        default: String(localized: "“\(first)” and \(others) other folders stay in the library as ordinary folders.")
        }
        return mirror + "\n\n" + folders
    }

    // MARK: - Sync

    private var syncSection: some View {
        Section {
            LabeledContent {
                Button("Sync Now") { service.syncNow() }
                    .disabled(service.syncState != .idle)
            } label: {
                syncStatus
            }
            Toggle(isOn: $usesPreviews) {
                Text("Use Immich Previews for Thumbnails")
                Text("Much faster on a NAS. The full view always reads the original.")
            }
        } header: {
            SectionHeader("Sync") {
                Text("Immich's dates, cameras, ratings and albums are mirrored into the library database, so they are available offline and the scan skips reading headers for files Immich already knows. Runs on launch and every 15 minutes.")
            }
        }
    }

    private func loadAccount() {
        guard let account = service.account else { return }
        serverURL = account.serverURL
        apiKey = service.apiKey() ?? ""
    }

    private func test() {
        isTesting = true
        connection = nil
        connectionError = nil
        Task {
            defer { isTesting = false }
            do {
                connection = try await service.testConnection(serverURL: ImmichService.normalizedServerURL(serverURL), apiKey: apiKey)
            } catch {
                connectionError = error.localizedDescription
            }
        }
    }

    private func save() {
        isSaving = true
        connectionError = nil
        Task {
            defer { isSaving = false }
            do {
                try await service.saveAccount(serverURL: serverURL, apiKey: apiKey)
                connection = try? await service.testConnection(serverURL: ImmichService.normalizedServerURL(serverURL), apiKey: apiKey)
            } catch {
                connectionError = error.localizedDescription
            }
        }
    }

    // MARK: - Media folder

    private var mediaFolderSection: some View {
        Section {
            if let root = service.mediaRoot {
                LabeledContent {
                    Button("Change…") { pickMediaFolder() }
                } label: {
                    Text(root.localPrefix)
                        .font(.callout.monospaced())
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .textSelection(.enabled)
                        .help(root.localPrefix)
                    if let reach = service.reach, reach.otherAssets > 0 || reach.sharedAlbums > 0 {
                        Text("Plus \(reach.otherAssets, format: .number) shared photos and videos from \(reach.otherOwners, format: .number) people")
                    }
                }
                DisclosureGroup("Details") {
                    LabeledContent("On the server") {
                        Text(root.serverPrefix).font(.callout.monospaced()).foregroundStyle(.secondary)
                            .lineLimit(1).truncationMode(.middle)
                    }
                    if let layout = service.serverLayout {
                        LabeledContent("Your photos") {
                            Text(layout.ownFolders.joined(separator: ", ")).font(.callout.monospaced())
                                .lineLimit(1).truncationMode(.middle)
                        }
                    }
                    if let reach = service.reach, reach.sharedAlbums > 0 {
                        LabeledContent("Shared albums") {
                            Text(reach.sharedAlbums, format: .number)
                        }
                    }
                }
                HStack {
                    Spacer()
                    // The reason in place of the button, not alongside a
                    // disabled one nor under a tooltip alone: "Add to
                    // Mirume" no-ops while no sync has named the folders,
                    // and a button that reads clickable and does nothing was
                    // the silent case. When the folders exist, the button and
                    // its help carry the same sentence.
                    if service.ownMediaFolders.isEmpty {
                        Text(addHelp)
                            .font(.callout)
                            .foregroundStyle(.secondary)
                            .help(addHelp)
                    } else if let project {
                        Text("Adds them to the open project, “\(project.title)”.")
                            .font(.callout)
                            .foregroundStyle(.secondary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                        Button("Add to Mirume") { service.addMediaFolderToLibrary() }
                            .help(addHelp)
                    } else {
                        Text("Open a library window to add media.")
                            .font(.callout)
                            .foregroundStyle(.secondary)
                        Button("Add to Mirume") { service.addMediaFolderToLibrary() }
                            .disabled(true)
                    }
                }
            } else {
                LabeledContent {
                    HStack {
                        if isSettingMedia { ProgressView().controlSize(.small) }
                        Button("Choose…") { pickMediaFolder() }
                            .disabled(service.serverLayout == nil || isSettingMedia)
                    }
                } label: {
                    Text(service.serverLayout == nil
                        ? "Waiting for the first sync…"
                        : "Not chosen yet")
                    Text("The folder with “upload” and “thumbs” in it, or its “upload” folder.")
                }
            }
            if let mediaError {
                Text(mediaError).font(.callout).foregroundStyle(.red)
            }
        } header: {
            SectionHeader("Media Folder") {
                Text("Immich keeps everything it imports here, each user in a folder of their own. Mirume adds only yours, plus — file by file — the photos of partners and shared albums you can see in Immich. Trash and the Locked Folder never appear; archived photos do, marked as archived.")
            }
        }
    }

    /// What "Add to Mirume" will do — named, because this relay was the
    /// first stop of the albums-showing-nothing bug: it silently no-ops until
    /// a sync has named the account's own folders, and a disabled button with
    /// a reason is the difference between waiting and wondering.
    private var addHelp: String {
        let folders = service.serverLayout?.ownFolders ?? []
        guard !folders.isEmpty else {
            return String(localized: "Waiting for the first sync — it is what names your folders inside the media folder.")
        }
        return String(localized: "Adds your folders (\(folders.joined(separator: ", "))), plus the photos of partners and shared albums, to the current project")
    }

    private func pickMediaFolder() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.prompt = String(localized: "Choose")
        panel.message = String(localized: "Choose Immich’s media folder, or its “upload” folder.")
        if let root = service.mediaRoot {
            panel.directoryURL = URL(filePath: root.localPrefix, directoryHint: .isDirectory)
        }
        guard panel.runModal() == .OK, let url = panel.url else { return }
        mediaError = nil
        isSettingMedia = true
        Task {
            defer { isSettingMedia = false }
            do {
                try await service.setMediaFolder(url)
            } catch {
                mediaError = error.localizedDescription
            }
        }
    }

    // MARK: - External libraries

    private var externalLibrariesSection: some View {
        Section {
            if rows.isEmpty {
                Text("None")
                    .foregroundStyle(.secondary)
            }
            ForEach($rows) { $row in
                MappingRowView(
                    row: $row,
                    onChange: { mappingsDirty = true },
                    onRemove: { remove(row) },
                    onAdd: { service.addToLibrary(record(for: row)) }
                )
            }
            HStack(spacing: 8) {
                Button("Add Folder", systemImage: "plus") {
                    rows.append(MappingRow(serverPrefix: "", localPrefix: ""))
                    mappingsDirty = true
                }
                Button("Find Mine") { propose() }
                    .help("Lists the external libraries on the server that belong to you")
                Spacer()
                if let mappingsError {
                    Text(mappingsError).font(.callout).foregroundStyle(.red).lineLimit(2)
                }
                Button("Save") { saveMappings() }
                    .disabled(!mappingsDirty)
            }
        } header: {
            SectionHeader("External Libraries") {
                Text("Folders Immich indexes where they are, outside its media folder. Each row pairs the folder as the server sees it with the same folder as mounted here. Only libraries that belong to you are offered.")
            }
        }
        .disabled(service.mediaRoot == nil)
    }

    private func loadMappings() {
        guard !mappingsDirty else { return }
        let stored = service.externalMappings
        // Unchanged rows keep their identities, so a field being edited is
        // not torn down and rebuilt under the cursor.
        let same = rows.count == stored.count && zip(rows, stored).allSatisfy {
            $0.serverPrefix == $1.serverPrefix && $0.localPrefix == $1.localPrefix && $0.libraryID == $1.libraryID
        }
        guard !same else { return }
        rows = stored.map {
            MappingRow(serverPrefix: $0.serverPrefix, localPrefix: $0.localPrefix, libraryID: $0.libraryID)
        }
    }

    private func remove(_ row: MappingRow) {
        rows.removeAll { $0.id == row.id }
        mappingsDirty = true
    }

    private func record(for row: MappingRow) -> ImmichPathMappingRecord {
        ImmichPathMappingRecord(
            accountID: service.account?.id ?? "", serverPrefix: row.serverPrefix,
            localPrefix: row.localPrefix, libraryID: row.libraryID, kind: .external
        )
    }

    private func propose() {
        mappingsError = nil
        Task {
            do {
                let proposed = try await service.proposeExternalLibraries()
                let existing = Set(rows.map(\.serverPrefix))
                for mapping in proposed where !existing.contains(mapping.serverPrefix) {
                    rows.append(MappingRow(serverPrefix: mapping.serverPrefix, localPrefix: "", libraryID: mapping.libraryID))
                    mappingsDirty = true
                }
                if proposed.isEmpty {
                    mappingsError = String(localized: "No external libraries of yours that are not listed already.")
                }
            } catch {
                mappingsError = error.localizedDescription
            }
        }
    }

    private func saveMappings() {
        mappingsError = nil
        let records = (service.mediaRoot.map { [$0] } ?? []) + rows.map(record(for:))
        Task {
            do {
                try await service.saveMappings(records)
                mappingsDirty = false
                loadMappings()
            } catch {
                mappingsError = error.localizedDescription
            }
        }
    }

    // MARK: - Sync status

    @ViewBuilder
    private var syncStatus: some View {
        switch service.syncState {
        case .syncing(.assets(let seen)):
            HStack(spacing: 6) {
                ProgressView().controlSize(.small)
                Text("Reading assets… \(seen, format: .number)")
            }
            .font(.callout).foregroundStyle(.secondary)
        case .syncing(.albums):
            HStack(spacing: 6) { ProgressView().controlSize(.small); Text("Reading albums…") }
                .font(.callout).foregroundStyle(.secondary)
        case .syncing(.linking):
            HStack(spacing: 6) { ProgressView().controlSize(.small); Text("Matching files…") }
                .font(.callout).foregroundStyle(.secondary)
        case .idle:
            if let error = service.lastError {
                Label(error, systemImage: "exclamationmark.triangle.fill")
                    .font(.callout).foregroundStyle(.orange)
            } else if let report = service.lastReport, let at = service.account?.lastSyncAt {
                Text("\(report.assetsSeen, format: .number) assets, \(report.albums, format: .number) albums · \(at, format: .relative(presentation: .named))")
                    .font(.callout).foregroundStyle(.secondary)
            } else if let at = service.account?.lastSyncAt {
                Text("Last sync \(at, format: .relative(presentation: .named))")
                    .font(.callout).foregroundStyle(.secondary)
            } else {
                Text("Never synced").font(.callout).foregroundStyle(.secondary)
            }
        }
    }
}

private struct MappingRow: Identifiable, Equatable {
    let id = UUID()
    var serverPrefix: String
    var localPrefix: String
    var libraryID: String? = nil
}

private struct MappingRowView: View {
    @Binding var row: MappingRow
    let onChange: () -> Void
    let onRemove: () -> Void
    let onAdd: () -> Void

    var body: some View {
        HStack(spacing: 6) {
            TextField("On the server", text: $row.serverPrefix, prompt: Text("/mnt/photos"))
                .onChange(of: row.serverPrefix) { _, _ in onChange() }
                .labelsHidden()
            Image(systemName: "arrow.right")
                .foregroundStyle(.secondary)
                .accessibilityHidden(true)
            TextField("On this Mac", text: $row.localPrefix, prompt: Text("/Volumes/NAS/Photos"))
                .onChange(of: row.localPrefix) { _, _ in onChange() }
                .labelsHidden()
            Menu {
                Button("Choose Folder on This Mac…") { choose() }
                Button("Add to Mirume") { onAdd() }
                    .disabled(row.localPrefix.isEmpty)
                Divider()
                Button("Remove", role: .destructive) { onRemove() }
            } label: {
                Image(systemName: "ellipsis.circle")
            }
            .menuStyle(.borderlessButton)
            .menuIndicator(.hidden)
            .fixedSize()
            .help(row.libraryID.map { String(localized: "External library \($0.prefix(8))…") } ?? "")
            // The action this menu is for, not the library's ID: the help can
            // keep showing what the row is pinned to, but VoiceOver needs to
            // find a menu that does something.
            .accessibilityLabel(Text("Path Mapping Options"))
        }
        .font(.callout.monospaced())
    }

    private func choose() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.prompt = String(localized: "Choose")
        if !row.localPrefix.isEmpty {
            panel.directoryURL = URL(filePath: row.localPrefix, directoryHint: .isDirectory)
        }
        guard panel.runModal() == .OK, let url = panel.url else { return }
        row.localPrefix = url.path(percentEncoded: false)
        onChange()
    }
}

/// A section title with its explanation one click away instead of under it.
///
/// The paragraphs that used to be footers are true and worth keeping, but read
/// once; stacked under every section they were most of the window's height.
private struct SectionHeader<Explanation: View>: View {
    let title: LocalizedStringKey
    @ViewBuilder let explanation: Explanation

    @State private var isShowing = false

    init(_ title: LocalizedStringKey, @ViewBuilder explanation: () -> Explanation) {
        self.title = title
        self.explanation = explanation()
    }

    var body: some View {
        HStack(spacing: 4) {
            Text(title)
            Button {
                isShowing.toggle()
            } label: {
                Image(systemName: "info.circle")
            }
            .buttonStyle(.borderless)
            .help("About this section")
            .popover(isPresented: $isShowing, arrowEdge: .bottom) {
                explanation
                    .font(.callout)
                    .fixedSize(horizontal: false, vertical: true)
                    .frame(width: 300, alignment: .leading)
                    .padding(14)
            }
        }
    }
}
