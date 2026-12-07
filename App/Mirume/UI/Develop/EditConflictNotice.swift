import MirumeCoordinator
import SwiftUI

/// Shown at the top of `EditPanel` (below Histogram/Navigator) when another
/// window currently holds the exclusive edit lease for this photo.
///
/// The photo remains fully viewable (including live updates as the other
/// window saves), while editing controls are disabled until the user either
/// switches to the editing window, takes over editing here, or the other
/// window leaves the photo.
struct EditConflictNotice: View {
    let holder: EditLeaseInfo
    @Environment(DevelopModel.self) private var develop

    var body: some View {
        HStack(alignment: .top, spacing: 8) {
            Image(systemName: "lock.fill")
                .foregroundStyle(.blue)
            VStack(alignment: .leading, spacing: 6) {
                Text("Being edited in another window")
                    .font(.callout.weight(.semibold))
                Text("This photo is currently being edited in “\(holder.ownerTitle)”. You can view it here, switch to that window, or take over editing.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                // Stacked so English and longer German labels fit cleanly at
                // the inspector's 240 pt minimum width.
                VStack(alignment: .leading, spacing: 4) {
                    Button("Show Editing Window") {
                        develop.focusEditingWindow()
                    }
                    .disabled(develop.isStealingEdit)

                    Button {
                        develop.stealEdit()
                    } label: {
                        HStack(spacing: 6) {
                            if develop.isStealingEdit {
                                ProgressView()
                                    .controlSize(.mini)
                            }
                            Text("Edit Here")
                        }
                    }
                    .disabled(develop.isStealingEdit)
                }
                .controlSize(.small)
            }
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(.blue.opacity(0.08), in: RoundedRectangle(cornerRadius: 8))
        .padding(.horizontal, 14)
        .padding(.vertical, 6)
    }
}
