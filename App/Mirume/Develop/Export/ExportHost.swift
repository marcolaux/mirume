import AppKit
import SwiftUI

/// File ▸ Export… (⌘E), over the viewer's frame or the grid's selection.
struct ExportCommand: View {
    let commands: CommandSource

    var body: some View {
        Button("Export…") { commands.export?.present() }
            .keyboardShortcut("e", modifiers: .command)
            .disabled(!(commands.export?.canPresent ?? false) || !commands.libraryWindowIsKey)
    }
}

/// Presents the export sheet and shows the batch's progress as a pill over this
/// window, so each window can run exports independently.
struct ExportHost: ViewModifier {
    let export: ExportModel

    func body(content: Content) -> some View {
        content
            .sheet(isPresented: Binding(get: { export.isPresenting }, set: { export.isPresenting = $0 })) {
                ExportSheet(model: export)
            }
            .modifier(ExportProgressOverlay(export: export))
    }
}

/// The progress pill alone, without the sheet — for the viewer overlay's root
/// (`ViewerOverlayRoot`), which is the topmost view while the viewer is up and
/// shows the pill the content pane would otherwise put underneath a
/// photograph. `import`-level, so both roots share one instance's view of the
/// batch.
struct ExportProgressOverlay: ViewModifier {
    let export: ExportModel?

    func body(content: Content) -> some View {
        content
            .overlay(alignment: .bottomTrailing) {
                if export?.batch != nil, let export {
                    ExportProgressPill(model: export)
                        .padding(16)
                        .motionTransition(.move(edge: .bottom).combined(with: .opacity))
                }
            }
            // Under Reduce Motion the pill fades in place instead of rising.
            .motionAnimation(.snappy(duration: 0.2), reduced: .easeOut(duration: ChromeTiming.quickFade),
                             value: export?.batch != nil)
    }
}

/// Count, current file and Cancel while it runs; the result and Show in
/// Finder when it is done.
///
/// Not private: `WindowSheetsRoot` places it itself, to report its frame to a
/// host that lets every other click through to the panes beneath.
struct ExportProgressPill: View {
    let model: ExportModel

    var body: some View {
        if let batch = model.batch {
            HStack(spacing: 12) {
                if batch.isFinished {
                    finished(batch)
                } else {
                    running(batch)
                }
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 10)
            .frame(maxWidth: 380)
            // The viewer's glass card, not a pre-glass recipe: material plus a
            // hairline stroke plus a drop shadow were three ways of doing what
            // glass carries in one. Glass supplies its own edge and depth, so
            // the stroke and shadow go with the material.
            .glassCard()
        }
    }

    @ViewBuilder
    private func running(_ batch: ExportModel.Batch) -> some View {
        ProgressView(value: Double(batch.completed), total: Double(max(batch.total, 1)))
            .progressViewStyle(.circular)
            .controlSize(.small)
        VStack(alignment: .leading, spacing: 2) {
            if batch.isCancelling {
                Text("Cancelling…").font(.callout.weight(.medium))
            } else {
                Text("Exporting \(min(batch.completed + 1, batch.total)) of \(batch.total)")
                    .font(.callout.weight(.medium))
            }
            if let current = batch.current {
                Text(current).font(.caption).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
            }
        }
        Spacer(minLength: 8)
        Button("Cancel") { model.cancel() }
            .controlSize(.small)
            .disabled(batch.isCancelling)
    }

    @ViewBuilder
    private func finished(_ batch: ExportModel.Batch) -> some View {
        let clean = batch.failures.isEmpty && batch.skippedCount == 0 && batch.refusal == nil
        Image(systemName: clean ? "checkmark.circle.fill" : "exclamationmark.triangle.fill")
            .foregroundStyle(clean ? .green : .orange)
        VStack(alignment: .leading, spacing: 2) {
            if let refusal = batch.refusal {
                Text(refusal)
                    .font(.callout.weight(.medium))
                    .fixedSize(horizontal: false, vertical: true)
            } else {
                Text(batch.succeeded == 1 ? "Exported 1 file" : "Exported \(batch.succeeded) files")
                    .font(.callout.weight(.medium))
            }
            if !batch.failures.isEmpty {
                Text("\(batch.failures.count) failed: \(batch.failures.prefix(3).joined(separator: ", "))")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(2)
            }
            if batch.skippedCount > 0 {
                Text("Not written: \(batch.skipped.prefix(2).joined(separator: "; "))")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(2)
                    .help(batch.skipped.joined(separator: "\n"))
            }
        }
        Spacer(minLength: 8)
        if !batch.outputs.isEmpty {
            Button("Show in Finder") { model.showInFinder() }
                .controlSize(.small)
        }
        Button {
            model.dismissBatch()
        } label: {
            Image(systemName: "xmark")
        }
        .buttonStyle(.borderless)
        .help("Dismiss")
        .accessibilityLabel(Text("Dismiss"))
    }
}
