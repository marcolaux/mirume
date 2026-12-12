import AppKit
import MirumeCore
import MirumeDB
import MirumeCoordinator
import MirumeTeam
import SwiftUI

/// Settings ▸ Team: several people working on the same pictures, each with
/// their own library (docs/TEAM-SYNC.md).
///
/// Not joined, the pane offers the two ways in — create a team in a folder on
/// the shared drive, or join the one a colleague created — and the name
/// colleagues will see. Joined, it shows where the team lives, whether it is
/// reachable, the shared folders and where each is on this Mac, who else is
/// in the team, and who is reviewing what.
struct TeamSettingsPane: View {
    let team: TeamService
    let library: LibraryDatabase

    @State private var author = TeamService.defaultAuthor
    @State private var teamName = ""
    @State private var confirmingLeave = false
    @State private var mappingWarning: MappingWarning?

    struct MappingWarning: Identifiable {
        let id = UUID()
        let root: TeamRootState
        let url: URL
        let check: TeamSync.MappingCheck
    }

    var body: some View {
        Form {
            if let membership = team.status.membership {
                joined(membership)
            } else {
                notJoined
            }
            if let error = team.lastError {
                Section {
                    Label(error, systemImage: "exclamationmark.triangle.fill")
                        .foregroundStyle(.red)
                        .textSelection(.enabled)
                }
            }
        }
        .formStyle(.grouped)
        .disabled(team.isWorking)
        .onAppear {
            if let current = team.status.membership?.author { author = current }
        }
        .alert(item: $mappingWarning) { warning in
            Alert(
                title: Text("Use this folder for “\(warning.root.name)”?"),
                message: Text("The team names \(warning.check.checked) files in this shared folder; none of them are in the folder you chose. Its pictures may be somewhere else on this Mac."),
                primaryButton: .default(Text("Use Anyway")) {
                    Task { await team.mapRoot(warning.root.id, to: warning.url) }
                },
                secondaryButton: .cancel()
            )
        }
        .confirmationDialog("Leave the team “\(team.status.membership?.teamName ?? "")”?",
                            isPresented: $confirmingLeave) {
            Button("Leave Team", role: .destructive) { Task { await team.leaveTeam() } }
        } message: {
            Text("Your ratings, tags, notes, edits and albums stay in your library. Changes not yet sent to the team are dropped, and you no longer receive your colleagues’ changes.")
        }
    }

    // MARK: - Not in a team

    @ViewBuilder private var notJoined: some View {
        Section {
            Text("Work on the same pictures with other people. Everyone keeps their own library; ratings, color labels, tags, notes, edits, virtual copies, albums, bins and styles travel through a small folder on the shared drive, “.mirume-team”, which Mirume writes beside your pictures. Nothing else on the drive is changed.")
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            TextField("Your Name", text: $author, prompt: Text(TeamService.defaultAuthor))
        }
        Section {
            LabeledContent {
                Button("Join Team…") { join() }
            } label: {
                Text("Join a Team")
                Text("Choose the folder on the shared drive where a colleague created the team.")
            }
            LabeledContent {
                Button("Create Team…") { create() }
            } label: {
                Text("Create a Team")
                Text("Choose a folder on the shared drive that holds the pictures, or the folder above them.")
            }
            TextField("Team Name", text: $teamName, prompt: Text("Studio"))
        }
    }

    private func join() {
        guard let url = chooseFolder(message: String(localized: "Choose the folder that holds the team (“.mirume-team”).")) else { return }
        Task { await team.joinTeam(at: url, author: resolvedAuthor) }
    }

    private func create() {
        guard let url = chooseFolder(message: String(localized: "Choose a folder on the shared drive. The team’s folder is created inside it.")) else { return }
        let name = teamName.trimmingCharacters(in: .whitespacesAndNewlines)
        Task { await team.createTeam(in: url, name: name.isEmpty ? url.lastPathComponent : name, author: resolvedAuthor) }
    }

    private var resolvedAuthor: String {
        let trimmed = author.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.isEmpty ? TeamService.defaultAuthor : trimmed
    }

    // MARK: - In a team

    @ViewBuilder private func joined(_ membership: TeamMembership) -> some View {
        Section {
            LabeledContent("Team", value: membership.teamName)
            LabeledContent {
                HStack {
                    Button("Show in Finder") {
                        NSWorkspace.shared.activateFileViewerSelecting([URL(filePath: membership.folderPath)])
                    }
                    Button("Locate…") {
                        if let url = chooseFolder(message: String(localized: "Choose where the team’s folder is now.")) {
                            Task { await team.relocateTeamFolder(to: url) }
                        }
                    }
                }
            } label: {
                Text("Team Folder")
                Text(verbatim: membership.folderPath)
            }
            LabeledContent {
                Button("Sync Now") { Task { await team.syncNow() } }
            } label: {
                Text("Status")
                Text(statusLine)
            }
            TextField("Your Name", text: $author)
                .onSubmit { Task { await team.setAuthor(author) } }
        }

        Section {
            ForEach(team.status.roots) { root in
                rootRow(root)
            }
            LabeledContent {
                Button("Add Shared Folder…") {
                    if let url = chooseFolder(message: String(localized: "Choose a folder of pictures to share with the team.")) {
                        Task { await team.addRoot(at: url) }
                    }
                }
            } label: {
                Text("Share a Folder")
                Text("Its pictures’ ratings, labels, tags, notes, edits, virtual copies and album memberships are shared from now on, including what you already did.")
            }
        } header: {
            Text("Shared Folders")
        } footer: {
            Text("Each Mac may reach the shared drive under another name. Mirume finds a folder by itself when it sits beside the team folder; otherwise choose where it is on this Mac once.")
        }

        Section("People") {
            ForEach(team.status.members, id: \.id) { member in
                LabeledContent {
                    Text(member.lastSeen, format: .relative(presentation: .named))
                        .foregroundStyle(.secondary)
                } label: {
                    Text(member.id == membership.device ? String(localized: "\(member.author) (this Mac)") : member.author)
                    Text(verbatim: "\(member.platform) · \(member.app)")
                }
            }
        }

        if !team.status.claims.isEmpty {
            Section("Reviews in Progress") {
                ForEach(team.status.claims, id: \.self) { claim in
                    LabeledContent {
                        Text(claim.startedAt, format: .dateTime.hour().minute())
                            .foregroundStyle(.secondary)
                    } label: {
                        Text(claim.author)
                        Text(verbatim: claimPlace(claim))
                    }
                }
            }
        }

        Section {
            LabeledContent {
                Button("Read Again") { Task { await team.readEverythingAgain(library: library) } }
            } label: {
                Text("Read Colleagues’ Changes Again")
                Text("For a folder you removed from the library and added back. Nothing newer is overwritten.")
            }
            LabeledContent {
                Button("Leave Team…", role: .destructive) { confirmingLeave = true }
            } label: {
                Text("Leave Team")
            }
        }
    }

    private var statusLine: String {
        let status = team.status
        var parts: [String] = []
        switch status.phase {
        case .notJoined: break
        case .offline:
            parts.append(String(localized: "The team folder is not reachable. Changes wait until it is."))
        case .failed(let message):
            parts.append(String(localized: "Last sync failed: \(message)"))
        case .idle:
            if let last = status.lastSync {
                parts.append(String(localized: "Synced \(last.formatted(date: .omitted, time: .shortened))"))
            }
        }
        if status.outbox > 0 {
            parts.append(String(localized: "\(status.outbox) changes not sent yet"))
        }
        let parked = status.parked.values.reduce(0, +)
        if parked > 0 {
            parts.append(String(localized: "\(parked) changes wait for pictures not in this library"))
        }
        if status.unreadableLines > 0 {
            parts.append(String(localized: "Some changes come from a newer Mirume and were skipped"))
        }
        return parts.joined(separator: " · ")
    }

    @ViewBuilder private func rootRow(_ root: TeamRootState) -> some View {
        LabeledContent {
            HStack {
                if root.localPath != nil {
                    Button("Show in Finder") {
                        if let path = root.localPath { NSWorkspace.shared.activateFileViewerSelecting([URL(filePath: path)]) }
                    }
                }
                Button(root.localPath == nil ? String(localized: "Locate…") : String(localized: "Change…")) {
                    locate(root)
                }
            }
        } label: {
            Label {
                Text(root.name)
                if let path = root.localPath {
                    Text(verbatim: path)
                } else {
                    Text("Not on this Mac yet")
                }
            } icon: {
                Image(systemName: root.localPath == nil ? "questionmark.folder" : "folder")
            }
        }
    }

    private func locate(_ root: TeamRootState) {
        guard let url = chooseFolder(message: String(localized: "Where is “\(root.name)” on this Mac?")) else { return }
        Task {
            if let check = await team.checkMapping(of: root.id, at: url), check.checked > 0, check.found == 0 {
                mappingWarning = MappingWarning(root: root, url: url, check: check)
            } else {
                await team.mapRoot(root.id, to: url)
            }
        }
    }

    private func claimPlace(_ claim: TeamClaim) -> String {
        let root = team.status.roots.first { $0.id == claim.root }?.name ?? "?"
        return claim.folder.isEmpty ? root : root + "/" + claim.folder
    }

    private func chooseFolder(message: String) -> URL? {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.canCreateDirectories = false
        panel.showsHiddenFiles = true
        panel.prompt = String(localized: "Choose")
        panel.message = message
        guard panel.runModal() == .OK else { return nil }
        return panel.url
    }
}
