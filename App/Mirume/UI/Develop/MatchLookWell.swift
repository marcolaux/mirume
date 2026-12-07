import AppKit
import CoreGraphics
import MirumeCore
import MirumeDB
import MirumeDevelop
import SwiftUI
import UniformTypeIdentifiers

/// Match a Look reference well + 3-Take live picker (docs/MATCH-LOOK-PLAN.md).
/// Shared between Easy mode's Looks section and Advanced mode's Looks tab.
///
/// Flow:
/// 1. Empty / Ready: Drop an image, click Choose…, paste (⌘V), or right-click
///    any library photo ("Use as Reference").
/// 2. Matching (~130 ms on Apple Silicon): spinner + Cancel.
/// 3. 3-Take Picker: live preview cards for **Balanced (Editable)**,
///    **Balanced + LUT**, and **Expressive + LUT**. Clicking any card previews
///    it live on the full canvas without saving. **Apply** commits ONLY the
///    selected take (one undo step) and discards the other two; **Discard**
///    reverts cleanly.
/// 4. Applied Smooth Finish (if a LUT take was chosen): compact row with
///    Enable toggle, 0–100% Strength slider, and Remove button.
struct MatchLookWell: View {
    enum Mode { case easy, advanced }

    let mode: Mode

    @Environment(DevelopModel.self) private var develop
    @Environment(\.inspectorIsShown) private var inspectorIsShown
    @State private var isTargeted = false

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if mode == .easy {
                Text("Match a Look")
                    .font(.callout)
                    .lineLimit(1)
            }
            if let run = develop.matchRun {
                runningView(run)
            } else if let state = develop.matchProposal, state.targetID == develop.target?.id {
                takePicker(state)
            } else {
                if let match = develop.recipe.lookMatch {
                    appliedFinishRow(match)
                }
                if let last = develop.lastAppliedMatch, last.targetID == develop.target?.id {
                    lastAppliedSaveRow(last)
                }
                dropZone
            }
            if let notice = develop.matchNotice {
                Label {
                    Text(verbatim: notice)
                } icon: {
                    Image(systemName: "exclamationmark.triangle")
                }
                .font(.caption)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            }
        }
        .contentShape(Rectangle())
        .onDrop(of: [.fileURL, .image], isTargeted: $isTargeted) { acceptDrop($0) }
    }

    // MARK: - 3-Take Picker

    private func takePicker(_ state: DevelopModel.MatchProposalState) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            // Reference header
            HStack(spacing: 8) {
                Image(decorative: state.proposal.referenceThumbnail, scale: 1)
                    .resizable()
                    .scaledToFill()
                    .frame(width: 36, height: 36)
                    .clipShape(RoundedRectangle(cornerRadius: 5))
                VStack(alignment: .leading, spacing: 1) {
                    Text(verbatim: state.proposal.referenceName)
                        .font(.callout.weight(.medium))
                        .lineLimit(1)
                        .truncationMode(.middle)
                    Text("Choose a take to keep")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer(minLength: 0)
            }

            // Three selectable takes
            VStack(spacing: 6) {
                ForEach(state.proposal.takes) { take in
                    takeCard(take: take,
                             thumbnail: state.takeThumbnails[take.kind],
                             isSelected: state.selectedTake == take.kind)
                }
            }

            // Discard / Save & Apply / Apply bar
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 6) {
                    discardButton
                    Spacer(minLength: 4)
                    saveAndApplyButton
                    applyButton
                }
                VStack(alignment: .trailing, spacing: 6) {
                    HStack(spacing: 6) {
                        discardButton
                        Spacer(minLength: 4)
                        applyButton
                    }
                    saveAndApplyButton
                }
            }
            .padding(.top, 2)
        }
        .padding(8)
        .background(dropHighlight)
    }

    private var discardButton: some View {
        Button("Discard") { develop.discardMatchProposal() }
            .controlSize(.small)
            .fixedSize()
            .help("Discard all takes and restore your photo")
    }

    private var saveAndApplyButton: some View {
        Button {
            develop.applyAndSaveMatchProposal()
        } label: {
            Label("Save & Apply", systemImage: "bookmark")
        }
        .controlSize(.small)
        .fixedSize()
        .help("Apply the selected take and save this reference look to the Looks library")
    }

    private var applyButton: some View {
        Button("Apply") { develop.applyMatchProposal() }
            .buttonStyle(.borderedProminent)
            .controlSize(.small)
            .fixedSize()
            .help("Keep the selected take and discard the others")
    }

    private func takeCard(take: LookMatchTake, thumbnail: CGImage?, isSelected: Bool) -> some View {
        Button {
            develop.selectMatchTake(take.kind)
        } label: {
            HStack(spacing: 8) {
                Group {
                    if let thumbnail {
                        Image(decorative: thumbnail, scale: 1)
                            .resizable()
                            .scaledToFill()
                    } else {
                        Rectangle().fill(.quaternary)
                    }
                }
                .frame(width: 52, height: 36)
                .clipShape(RoundedRectangle(cornerRadius: 4))

                VStack(alignment: .leading, spacing: 1) {
                    Text(take.kind.title)
                        .font(.callout.weight(isSelected ? .semibold : .regular))
                        .foregroundStyle(.primary)
                        .lineLimit(1)
                    Text(take.kind.subtitle)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
                Spacer(minLength: 4)
                if isSelected {
                    Image(systemName: "checkmark.circle.fill")
                        .foregroundStyle(Color.accentColor)
                        .font(.callout)
                }
            }
            .padding(6)
            .background {
                RoundedRectangle(cornerRadius: 6)
                    .fill(isSelected ? Color.accentColor.opacity(0.12) : Color.primary.opacity(0.04))
                    .overlay {
                        RoundedRectangle(cornerRadius: 6)
                            .strokeBorder(isSelected ? Color.accentColor : Color.primary.opacity(0.12),
                                          lineWidth: isSelected ? 1.5 : 0.5)
                    }
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(isSelected ? .isSelected : [])
    }

    // MARK: - Post-apply save to Looks row

    private func lastAppliedSaveRow(_ last: DevelopModel.AppliedMatchState) -> some View {
        let name = last.referenceName.isEmpty ? String(localized: "Matched Look") : last.referenceName
        return HStack(alignment: .center, spacing: 8) {
            Group {
                if let image = last.referenceImage {
                    Image(decorative: image, scale: 1)
                        .resizable()
                        .scaledToFill()
                } else {
                    ZStack {
                        RoundedRectangle(cornerRadius: 4).fill(.quaternary)
                        Image(systemName: "photo")
                            .font(.system(size: 11))
                            .foregroundStyle(.secondary)
                    }
                }
            }
            .frame(width: 26, height: 26)
            .clipShape(RoundedRectangle(cornerRadius: 4))
            VStack(alignment: .leading, spacing: 1) {
                Text(verbatim: name)
                    .font(.caption.weight(.medium))
                    .lineLimit(1)
                    .truncationMode(.middle)
                Text(last.take.title)
                    .font(.caption2)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            Spacer(minLength: 4)
            if last.savedID != nil {
                Label("Saved to Looks", systemImage: "checkmark.circle.fill")
                    .font(.caption.weight(.medium))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
                    .fixedSize()
            } else if last.isSaving {
                ProgressView()
                    .controlSize(.mini)
            } else if last.referenceImage != nil, last.referenceProfile != nil {
                Button {
                    develop.saveLastAppliedMatch()
                } label: {
                    Label("Save to Looks", systemImage: "bookmark")
                }
                .controlSize(.small)
                .fixedSize()
                .help("Save “\(name)” to the Looks library to reuse on other photos")
            }
        }
        .padding(7)
        .background(RoundedRectangle(cornerRadius: 8).fill(.quaternary.opacity(0.35)))
    }

    // MARK: - Applied smooth LUT finish row

    private func appliedFinishRow(_ match: EditRecipe.LookMatch) -> some View {
        let name = match.name.isEmpty ? String(localized: "Matched Look") : match.name
        return VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .center, spacing: 8) {
                Image(systemName: "sparkles.rectangle.stack")
                    .foregroundStyle(match.isEnabled ? Color.accentColor : Color.secondary)
                VStack(alignment: .leading, spacing: 1) {
                    Text(verbatim: name)
                        .font(.callout.weight(.medium))
                        .foregroundStyle(match.isEnabled ? .primary : .secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                    Text("Smooth 3D Finish")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer(minLength: 4)
                Toggle("Enabled", isOn: Binding(get: { match.isEnabled },
                                                set: { develop.setLookMatchEnabled($0) }))
                    .toggleStyle(.checkbox)
                    .labelsHidden()
                    .help("Toggle smooth 3D colour finish")
                Button {
                    develop.removeLookMatch()
                } label: {
                    Image(systemName: "xmark.circle")
                        .foregroundStyle(.secondary)
                }
                .buttonStyle(.plain)
                .help("Remove smooth 3D finish (keeps editable sliders)")
                .accessibilityLabel(Text("Remove smooth 3D finish"))
            }
            if mode == .advanced {
                HStack(spacing: 6) {
                    Slider(value: Binding(get: { develop.recipe.lookMatch?.strength ?? 100 },
                                          set: { val in develop.edit { $0.lookMatch?.strength = val } }),
                           in: EditRecipe.LookMatch.strengthRange,
                           onEditingChanged: develop.gesture(String(localized: "Finish Strength")))
                        .controlSize(.mini)
                        .disabled(!match.isEnabled)
                        .accessibilityLabel(Text("Finish Strength"))
                    Text(verbatim: LUTTool.percent(match.strength))
                        .font(.caption.monospacedDigit())
                        .foregroundStyle(.secondary)
                        .frame(width: 36, alignment: .trailing)
                }
            }
        }
        .padding(7)
        .background(RoundedRectangle(cornerRadius: 8).fill(.quaternary.opacity(0.35)))
    }

    // MARK: - Running & Drop Zone

    private func runningView(_ run: DevelopModel.MatchRun) -> some View {
        HStack(spacing: 8) {
            ProgressView()
                .controlSize(.small)
            VStack(alignment: .leading, spacing: 1) {
                Text("Matching…")
                    .font(.callout)
                if !run.name.isEmpty {
                    Text(verbatim: run.name)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                }
            }
            Spacer(minLength: 4)
            Button("Cancel") { develop.cancelMatch() }
                .controlSize(.small)
        }
        .padding(8)
        .background(dropHighlight)
    }

    private var dropZone: some View {
        VStack(spacing: 7) {
            Image(systemName: "photo.on.rectangle.angled")
                .font(.system(size: 18))
                .foregroundStyle(.secondary)
                .accessibilityHidden(true)
            Text("Drop a reference photo or paste (⌘V) to get 3 takes.")
                .font(.caption)
                .foregroundStyle(.secondary)
                .multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
            HStack(spacing: 6) {
                Button("Choose…") { develop.chooseReferenceFile() }
                    .controlSize(.small)
                    .disabled(!develop.canTakeReference)
                    .help("Pick a reference image file")
                if develop.clipboardHasPicture {
                    Button("Paste") { develop.pasteReference() }
                        .controlSize(.small)
                        .disabled(!develop.canTakeReference)
                        .help("Use the picture on the clipboard as the reference")
                }
            }
        }
        .frame(maxWidth: .infinity)
        .task(id: inspectorIsShown) {
            guard inspectorIsShown else { return }
            while !Task.isCancelled {
                if NSApp.isActive { await develop.refreshClipboard() }
                try? await Task.sleep(for: .milliseconds(600))
            }
        }
        .padding(.vertical, 10)
        .padding(.horizontal, 10)
        .background {
            RoundedRectangle(cornerRadius: 8)
                .strokeBorder(isTargeted ? Color.accentColor : Color.primary.opacity(0.25),
                              style: StrokeStyle(lineWidth: isTargeted ? 2 : 1, dash: isTargeted ? [] : [4, 3]))
        }
    }

    @ViewBuilder
    private var dropHighlight: some View {
        if isTargeted {
            RoundedRectangle(cornerRadius: 8).strokeBorder(Color.accentColor, lineWidth: 2)
        } else {
            RoundedRectangle(cornerRadius: 8).fill(.quaternary.opacity(0.35))
        }
    }

    // MARK: - Drag & drop

    private func acceptDrop(_ providers: [NSItemProvider]) -> Bool {
        guard develop.canTakeReference, let provider = providers.first else { return false }
        if provider.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier) {
            _ = provider.loadObject(ofClass: URL.self) { url, _ in
                guard let url else { return }
                Task { @MainActor in develop.takeReference(fromFile: url) }
            }
            return true
        }
        if provider.hasItemConformingToTypeIdentifier(UTType.image.identifier) {
            provider.loadDataRepresentation(forTypeIdentifier: UTType.image.identifier) { data, _ in
                guard let data, !data.isEmpty else { return }
                Task { @MainActor in develop.takeReference(fromData: data) }
            }
            return true
        }
        return false
    }
}

extension LookMatchTakeKind {
    var title: LocalizedStringKey {
        switch self {
        case .balancedEdit: "Balanced (Editable)"
        case .balancedLUT: "Balanced + LUT"
        case .expressiveLUT: "Expressive + LUT"
        }
    }

    var localizedTitle: String {
        switch self {
        case .balancedEdit: String(localized: "Balanced (Editable)")
        case .balancedLUT: String(localized: "Balanced + LUT")
        case .expressiveLUT: String(localized: "Expressive + LUT")
        }
    }

    var subtitle: LocalizedStringKey {
        switch self {
        case .balancedEdit: "Native sliders only, no LUT"
        case .balancedLUT: "Sliders + smooth colour finish"
        case .expressiveLUT: "Bolder mood + smooth finish"
        }
    }
}
