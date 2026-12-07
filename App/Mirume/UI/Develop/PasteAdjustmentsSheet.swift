import MirumeCore
import SwiftUI

extension EditRecipe.Tool {
    /// Localized display name.
    var title: String {
        switch self {
        case .base: String(localized: "Base Characteristics")
        case .whiteBalance: String(localized: "White Balance")
        case .exposure: String(localized: "Exposure")
        case .highDynamicRange: String(localized: "High Dynamic Range")
        case .levels: String(localized: "Levels")
        case .curves: String(localized: "Curve")
        case .geometry: String(localized: "Crop & Rotation")
        case .colorBalance: String(localized: "Color Balance")
        case .colorEditor: String(localized: "Color Editor")
        case .blackAndWhite: String(localized: "Black & White")
        case .lut: String(localized: "LUT / Film Simulation")
        case .lookMatch: String(localized: "Match Look Finish")
        case .clarity: String(localized: "Clarity")
        case .dehaze: String(localized: "Dehaze")
        case .vignette: String(localized: "Vignetting")
        case .sharpening: String(localized: "Sharpening")
        case .noiseReduction: String(localized: "Noise Reduction")
        case .grain: String(localized: "Film Grain")
        case .purpleFringe: String(localized: "Purple Fringing")
        case .moire: String(localized: "Moiré")
        case .lens: String(localized: "Lens Correction")
        case .keystone: String(localized: "Keystone")
        case .layers: String(localized: "Layers & Masks")
        case .smoothing: String(localized: "Skin Smoothing")
        case .monochrome: String(localized: "Structure & Toning")
        case .protection: String(localized: "Tonality Protection")
        case .adaptiveTone: String(localized: "Adaptive Tone")
        case .burnEdges: String(localized: "Burn Edges")
        }
    }

    /// The Edit panel tab this tool lives in, for grouping.
    var section: String {
        switch self {
        case .base: String(localized: "Base Characteristics")
        case .geometry, .lens, .keystone: String(localized: "Crop & Rotation")
        case .whiteBalance, .exposure, .highDynamicRange, .levels, .curves, .clarity, .dehaze, .vignette, .protection, .adaptiveTone, .burnEdges:
            String(localized: "Exposure & Tone")
        case .colorBalance, .colorEditor, .blackAndWhite, .monochrome: String(localized: "Color")
        case .lut, .lookMatch: String(localized: "Looks")
        case .smoothing: String(localized: "Portrait")
        case .sharpening, .noiseReduction, .grain, .purpleFringe, .moire: String(localized: "Detail")
        case .layers: String(localized: "Layers & Masks")
        }
    }
}

/// Which of the copied adjustments to apply, like Capture One's "Apply
/// adjustments" chooser. Tools the copied recipe doesn't change can't be
/// chosen: applying them would only clear the target's, which is not what a
/// paste of "these adjustments" means.
struct PasteAdjustmentsSheet: View {
    /// Tools the copied recipe actually changes; others are shown disabled.
    let available: Set<EditRecipe.Tool>
    @Binding var selection: Set<EditRecipe.Tool>
    /// How many photos it will apply to, for the button title.
    let targetCount: Int
    let onApply: () -> Void
    let onCancel: () -> Void

    private static let sections: [(title: String, tools: [EditRecipe.Tool])] = {
        var result: [(String, [EditRecipe.Tool])] = []
        for tool in EditRecipe.Tool.allCases {
            if let index = result.firstIndex(where: { $0.0 == tool.section }) {
                result[index].1.append(tool)
            } else {
                result.append((tool.section, [tool]))
            }
        }
        return result
    }()

    private var canApply: Bool { !selection.intersection(available).isEmpty }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("Apply Adjustments")
                .font(.headline)

            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    ForEach(Self.sections, id: \.title) { section in
                        sectionView(section.title, tools: section.tools)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(maxHeight: 420)

            HStack {
                Button("Select All") { selection = available }
                Button("Select None") { selection = [] }
            }
            .buttonStyle(.link)

            Divider()

            HStack {
                Spacer()
                Button("Cancel", role: .cancel, action: onCancel)
                    .keyboardShortcut(.cancelAction)
                Button(applyTitle, action: onApply)
                    .keyboardShortcut(.defaultAction)
                    .disabled(!canApply)
            }
        }
        .padding(20)
        .frame(width: 320)
    }

    private var applyTitle: String {
        targetCount == 1 ? String(localized: "Apply") : String(localized: "Apply to \(targetCount) Photos")
    }

    private func sectionView(_ title: String, tools: [EditRecipe.Tool]) -> some View {
        let usable = tools.filter(available.contains)
        let memberBindings = usable.map { binding(for: $0) }
        return VStack(alignment: .leading, spacing: 6) {
            Toggle(sources: memberBindings, isOn: \.self) {
                Text(verbatim: title)
            }
            .toggleStyle(.checkbox)
            .font(.subheadline.weight(.semibold))
            .disabled(usable.isEmpty)
            ForEach(tools, id: \.self) { tool in
                let isAvailable = available.contains(tool)
                Toggle(tool.title, isOn: binding(for: tool))
                    .toggleStyle(.checkbox)
                    .disabled(!isAvailable)
                    .help(isAvailable ? "" : String(localized: "Not in the copied adjustments"))
                    .padding(.leading, 18)
            }
        }
    }

    private func binding(for tool: EditRecipe.Tool) -> Binding<Bool> {
        Binding(
            get: { available.contains(tool) && selection.contains(tool) },
            set: { on in
                if on { selection.insert(tool) } else { selection.remove(tool) }
            }
        )
    }
}
