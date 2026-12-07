import MirumeCore
import SwiftUI

/// Shown in the Edit panel when the photo's sidecar holds another
/// application's develop settings: Mirume keeps editing in its library
/// and leaves those alone, offers a virtual copy for a separate version, and
/// can start from the settings it understands.
struct ForeignSettingsNotice: View {
    @Environment(DevelopModel.self) private var develop
    @State private var confirming = false

    var body: some View {
        HStack(alignment: .top, spacing: 8) {
            Image(systemName: "doc.badge.gearshape")
                .foregroundStyle(.orange)
            VStack(alignment: .leading, spacing: 6) {
                Text("Edited in another app")
                    .font(.callout.weight(.semibold))
                Text("This photo’s sidecar has develop settings from another app. Mirume won’t overwrite them; your edits stay in the library.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                // Stacked: two long German labels side by side would be wider
                // than the inspector.
                VStack(alignment: .leading, spacing: 4) {
                    Button("Start from These Settings") {
                        // An existing edit of ours is worth asking about first.
                        if develop.recipe.isIdentity {
                            develop.startFromForeignSettings()
                        } else {
                            confirming = true
                        }
                    }
                    .disabled(develop.isEditBlocked)
                    .help("Use the settings Mirume understands as this photo’s starting point")
                    .popover(isPresented: $confirming, arrowEdge: .bottom) {
                        VStack(alignment: .leading, spacing: 10) {
                            Text("Replace your adjustments?")
                                .font(.callout.weight(.semibold))
                            Text("The tools the other app set replace yours. Anything it has no equivalent for stays. You can undo this.")
                                .font(.caption)
                                .foregroundStyle(.secondary)
                                .fixedSize(horizontal: false, vertical: true)
                            HStack {
                                Spacer()
                                Button("Cancel") { confirming = false }
                                    .keyboardShortcut(.cancelAction)
                                Button("Replace") {
                                    confirming = false
                                    develop.startFromForeignSettings()
                                }
                                .keyboardShortcut(.defaultAction)
                            }
                        }
                        .padding(14)
                        .frame(width: 260)
                    }
                    Button("Edit a Virtual Copy") { develop.editVirtualCopyInstead() }
                }
                .controlSize(.small)
            }
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(.orange.opacity(0.08), in: RoundedRectangle(cornerRadius: 8))
        .padding(.horizontal, 14)
        .padding(.bottom, 6)
    }
}
