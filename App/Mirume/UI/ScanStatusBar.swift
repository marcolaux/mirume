import MirumeCoordinator
import SwiftUI

struct ScanStatusBar: View {
    let activity: LibraryProjectModel.ScanActivity
    let onCancel: () -> Void
    let onDismiss: () -> Void

    @Environment(\.openWindow) private var openWindow

    var body: some View {
        VStack(spacing: 0) {
            if let group = failureGroups.first {
                FailureRow(
                    failure: group.first,
                    folders: group.folders,
                    otherCauses: failureGroups.count - 1,
                    onDismiss: onDismiss
                )
                Divider()
            }
            progressRow
        }
        .background(.bar)
        .overlay(alignment: .top) { Divider() }
    }

    private var progressRow: some View {
        HStack(spacing: 12) {
            if !activity.isFinished {
                ProgressView()
                    .controlSize(.small)
            } else if activity.failures.isEmpty {
                Image(systemName: "checkmark.circle.fill")
                    .foregroundStyle(.green)
                    .accessibilityLabel(Text("Done"))
            }

            Text(summary)
                .monospacedDigit()

            // Counts are the way in, not the end of the story: each one opens
            // the Activity window, which names the files and says why.
            if activity.progress.skipped > 0 {
                countButton(
                    Text("\(activity.progress.skipped) skipped"),
                    systemImage: "exclamationmark.triangle"
                )
            }
            if activity.progress.incomplete > 0 {
                countButton(
                    Text("\(activity.progress.incomplete) without metadata"),
                    systemImage: "calendar.badge.exclamationmark"
                )
            }

            Spacer()

            Button("Details…") { openWindow(id: ActivityView.windowID) }
                .buttonStyle(.link)
                .controlSize(.small)

            if !activity.isFinished {
                Button("Stop", action: onCancel)
                    .controlSize(.small)
            } else {
                Button("Close", systemImage: "xmark", action: onDismiss)
                    .labelStyle(.iconOnly)
                    .buttonStyle(.borderless)
                    .controlSize(.small)
                    .foregroundStyle(.secondary)
                    .help("Hide this bar")
            }
        }
        .font(.callout)
        .padding(.horizontal, 14)
        .padding(.vertical, 9)
        .contentShape(.rect)
        .onTapGesture { openWindow(id: ActivityView.windowID) }
    }

    private func countButton(_ title: Text, systemImage: String) -> some View {
        Button {
            openWindow(id: ActivityView.windowID)
        } label: {
            Label { title } icon: { Image(systemName: systemImage) }
                .monospacedDigit()
        }
        .buttonStyle(.borderless)
        .foregroundStyle(.secondary)
        .help("Show which files, and why")
    }

    /// One row per *cause*, not per failure.
    ///
    /// An unregistered volume takes every root on it down together, so a
    /// five-folder drop from one card reader is five failures with one cause.
    /// Five identical red rows would be five times as alarming as the truth.
    private var failureGroups: [(first: ScanCoordinator.Failure, folders: [String])] {
        var order: [ScanCoordinator.Failure.Cause] = []
        var grouped: [ScanCoordinator.Failure.Cause: (ScanCoordinator.Failure, [String])] = [:]

        for failure in activity.failures {
            let folder = failure.url?.lastPathComponent
            if var existing = grouped[failure.cause] {
                if let folder, !existing.1.contains(folder) { existing.1.append(folder) }
                grouped[failure.cause] = existing
            } else {
                order.append(failure.cause)
                grouped[failure.cause] = (failure, folder.map { [$0] } ?? [])
            }
        }
        return order.compactMap { grouped[$0] }.map { (first: $0.0, folders: $0.1) }
    }

    /// `discovered` counts sidecars and camera proxies too, so reporting it
    /// would tell a user they have more photos than they do.
    private var summary: String {
        let found = activity.progress.new + activity.progress.existing + activity.progress.changed
        if activity.isFinished {
            return String(localized: "\(found) items")
        }
        return String(localized: "Scanning… \(found) items")
    }
}

/// The one part of this bar that does not go away on its own.
///
/// A scan whose volume or root never registered resolves nothing, and the only
/// other symptom is a grid that is empty or short — indistinguishable from a
/// folder that genuinely holds nothing. Counting it among "issues" alongside a
/// skipped sidecar is what makes it invisible.
private struct FailureRow: View {
    let failure: ScanCoordinator.Failure
    /// Every folder this one cause took down.
    let folders: [String]
    let otherCauses: Int
    let onDismiss: () -> Void

    @State private var showsDetail = false

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Image(systemName: "exclamationmark.octagon.fill")
                .foregroundStyle(.red)
                .accessibilityLabel(Text("Error"))

            VStack(alignment: .leading, spacing: 2) {
                Text(headline)
                    .fontWeight(.medium)
                if otherCauses > 0 {
                    Text("\(otherCauses) other problems")
                        .foregroundStyle(.secondary)
                }
                // Folded away by default. The underlying message names an API
                // and an identifier — the right thing to be able to copy into a
                // bug report, and the wrong thing to put in front of someone
                // who just dragged in a folder.
                DisclosureGroup(isExpanded: $showsDetail) {
                    Text(failure.message)
                        .font(.caption)
                        .monospaced()
                        .foregroundStyle(.secondary)
                        .textSelection(.enabled)
                        .fixedSize(horizontal: false, vertical: true)
                } label: {
                    Text("Details")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }

            Spacer()

            Button("Dismiss", action: onDismiss)
                .controlSize(.small)
        }
        .font(.callout)
        .padding(.horizontal, 14)
        .padding(.vertical, 9)
    }

    /// The wording does not branch on which precondition broke — that is not a
    /// user state, and asking someone to care which of our invariants failed
    /// helps nobody. It branches only on how much it took down.
    private var headline: String {
        if folders.count > 1 {
            return String(localized: "Could not read \(folders.count) folders. Nothing from them was added.")
        }
        guard let folder = folders.first else {
            return String(localized: "Part of this scan could not be read. Some files were not added.")
        }
        if failure.kind == .registrationFailed {
            return String(localized: "Could not add “\(folder)”.")
        }
        return String(localized: "Could not read “\(folder)”. Nothing from it was added.")
    }
}
