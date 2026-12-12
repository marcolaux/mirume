import AppKit
import MirumeCore
import MirumeCoordinator
import MirumeDB
import MirumeTeam
import SwiftUI

// Reviews in a team (docs/TEAM-SYNC.md, "Reviews: claims"): who is culling
// which folder, so two people do not review the same shoot at once. A claim
// locks nothing — the merge rules keep the data consistent anyway; it keeps
// people out of each other's way.

/// Start Review / End Review / Take Over, for a folder row's context menu.
/// Nothing at all for a folder outside every shared folder, or with no team.
struct TeamReviewMenuItems: View {
    let team: TeamService
    let folderURL: URL

    var body: some View {
        let path = folderURL.path(percentEncoded: false)
        if team.isJoined, let location = team.location(ofFolder: path) {
            Divider()
            if let claim = team.claim(coveringFolderAt: path), !team.isMine(claim) {
                Button("Take Over Review from \(claim.author)") {
                    Task { await start(location, takeOver: true) }
                }
            } else if let claim = team.claim(coveringFolderAt: path), team.isMine(claim),
                      claim.root == location.root, TeamPath.foldKey(claim.folder) == TeamPath.foldKey(location.folder) {
                Button("End Review") { Task { await team.endReview(of: location) } }
            } else {
                Button("Start Review") { Task { await start(location, takeOver: false) } }
            }
        }
    }

    private func start(_ location: (root: TeamRootID, folder: String), takeOver: Bool) async {
        guard case .heldBy(let claim) = await team.startReview(of: location, takeOver: takeOver) else { return }
        // Someone started a moment earlier.
        let alert = NSAlert()
        alert.messageText = String(localized: "\(claim.author) is already reviewing this folder")
        alert.informativeText = String(localized: "Started at \(claim.startedAt.formatted(date: .omitted, time: .shortened)). You can still look; changes from both of you are kept.")
        alert.runModal()
    }
}

/// A small badge on a folder row a colleague is reviewing.
struct TeamClaimBadge: View {
    let team: TeamService
    let folderURL: URL

    var body: some View {
        if team.isJoined, let claim = team.claim(coveringFolderAt: folderURL.path(percentEncoded: false)) {
            let mine = team.isMine(claim)
            Image(systemName: mine ? "person.crop.circle.badge.checkmark" : "person.crop.circle")
                .foregroundStyle(mine ? Color.accentColor : Color.orange)
                .help(mine
                      ? String(localized: "You are reviewing this")
                      : String(localized: "\(claim.author) is reviewing this"))
                .accessibilityLabel(Text(mine
                      ? String(localized: "You are reviewing this")
                      : String(localized: "\(claim.author) is reviewing this")))
        }
    }
}

/// The band over a grid whose folder a colleague is reviewing right now.
struct TeamClaimBar: View {
    let tab: WorkspaceTabModel

    var body: some View {
        let team = tab.project.services.team
        if team.isJoined, let path = folderPath, let claim = team.claim(coveringFolderAt: path), !team.isMine(claim) {
            VStack(spacing: 0) {
                HStack(spacing: 8) {
                    Image(systemName: "person.crop.circle")
                        .foregroundStyle(.orange)
                        .accessibilityHidden(true)
                    Text("\(claim.author) is reviewing \(place(claim, team: team)) since \(claim.startedAt.formatted(date: .omitted, time: .shortened)).")
                        .lineLimit(2)
                    Spacer(minLength: 0)
                }
                .font(.callout)
                .padding(.horizontal, 14)
                .padding(.vertical, 6)
                Divider()
            }
            .background(.bar, ignoresSafeAreaEdges: [])
        }
    }

    /// The one folder or source the tab shows, as an absolute path.
    private var folderPath: String? {
        guard tab.sidebarSelection.count == 1, let row = tab.sidebarSelection.first else { return nil }
        let sources = tab.project.sources
        switch row {
        case .root(let id):
            return sources.first { $0.id == id }?.url.path(percentEncoded: false)
        case .folder(let scope):
            guard let source = sources.first(where: { $0.id == scope.rootID }) else { return nil }
            return source.url.appending(path: scope.relativePath, directoryHint: .isDirectory).path(percentEncoded: false)
        default:
            return nil
        }
    }

    private func place(_ claim: TeamClaim, team: TeamService) -> String {
        if !claim.folder.isEmpty { return "“" + (claim.folder.split(separator: "/").last.map(String.init) ?? claim.folder) + "”" }
        return "“" + (team.status.roots.first { $0.id == claim.root }?.name ?? "") + "”"
    }
}

/// "Anna is editing this photo too": shown in the edit panel while a
/// colleague has the same picture open in Develop on their Mac. A hint, not a
/// lock — a lock held by a Mac that went to sleep on the NAS would shut
/// everyone out — and nothing is lost either way: different tools merge.
struct TeamEditNotice: View {
    let author: String

    var body: some View {
        HStack(alignment: .top, spacing: 8) {
            Image(systemName: "person.2.fill")
                .foregroundStyle(.orange)
            VStack(alignment: .leading, spacing: 4) {
                Text("\(author) is editing this photo too")
                    .font(.callout.weight(.semibold))
                Text("You can both work on it. Changes to different tools are combined; for the same tool, the later change wins.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(.orange.opacity(0.08), in: RoundedRectangle(cornerRadius: 8))
        .padding(.horizontal, 14)
        .padding(.vertical, 6)
    }
}
