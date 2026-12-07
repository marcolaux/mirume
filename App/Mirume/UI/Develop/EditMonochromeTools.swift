import MirumeCore
import MirumeDevelop
import SwiftUI

// The monochrome toolset (`EditRecipe.Monochrome`): structure by tonal range
// and a darkroom toning. On a file from a sensor without a colour filter
// array these stand where the colour tools would, which have nothing to work
// on there; on any other picture they follow them.

struct MonochromeTools: View {
    @Environment(DevelopModel.self) private var develop

    var body: some View {
        TonalStructureTool()
        // A toning is the whole print's colour: not inside a layer.
        if develop.activeLayerID == nil {
            Divider()
            ToningTool()
        }
    }
}

/// What the Color tab says in place of its colour tools on a monochrome
/// sensor's file.
struct MonochromeSensorHint: View {
    var body: some View {
        PanelHint(text: Text("This file is from a monochrome sensor. It has no colour to balance or mix, so the colour tools are not shown."))
    }
}

private struct TonalStructureTool: View {
    @Environment(DevelopModel.self) private var develop

    var body: some View {
        let gesture = develop.gesture(String(localized: "Structure"))
        let range = EditRecipe.Monochrome.structureRange
        ToolSection(title: "Structure", id: "tonalStructure",
                    isModified: develop.toolRecipe.normalized.monochrome?.hasStructure ?? false,
                    onReset: { develop.applyTools(String(localized: "Reset Structure")) { recipe in
                        recipe.monochrome?.resetStructure()
                    } }) {
            EditSlider(label: "Structure", value: develop.binding(\.monochrome, default: .init(), \.structure),
                       range: range, help: "Local contrast at every scale, from fine texture to broad shapes. Strong edges are left alone.",
                       onGesture: gesture)
            EditSlider(label: "Shadows", value: develop.binding(\.monochrome, default: .init(), \.structureShadows),
                       range: range, help: "Structure in the dark tones", onGesture: gesture)
            EditSlider(label: "Midtones", value: develop.binding(\.monochrome, default: .init(), \.structureMidtones),
                       range: range, help: "Structure in the middle tones", onGesture: gesture)
            EditSlider(label: "Highlights", value: develop.binding(\.monochrome, default: .init(), \.structureHighlights),
                       range: range, help: "Structure in the light tones", onGesture: gesture)
            EditSlider(label: "Fine Structure", value: develop.binding(\.monochrome, default: .init(), \.fineStructure),
                       range: range, help: "Brings out small differences in fine detail. Anything with a clear edge stays as it is.",
                       onGesture: gesture)
        }
    }
}

private struct ToningTool: View {
    @Environment(DevelopModel.self) private var develop

    private var toning: EditRecipe.Toning { develop.toolRecipe.monochrome?.toning ?? .init() }

    private func field(_ path: WritableKeyPath<EditRecipe.Toning, Double>) -> Binding<Double> {
        Binding(
            get: { toning[keyPath: path] },
            set: { value in develop.editTools { recipe in
                var group = recipe.monochrome ?? .init()
                group.toning[keyPath: path] = value
                recipe.monochrome = group
            } })
    }

    var body: some View {
        let gesture = develop.gesture(String(localized: "Toning"))
        let defaults = EditRecipe.Toning()
        ToolSection(title: "Toning", id: "toning",
                    isModified: !(develop.toolRecipe.normalized.monochrome?.toning.isIdentity ?? true),
                    onReset: { develop.applyTools(String(localized: "Reset Toning")) { $0.monochrome?.toning = .init() } }) {
            HStack {
                Text("Preset").font(.callout).frame(width: EditLabelWidth.width, alignment: .trailing)
                Menu {
                    ForEach(EditRecipe.Toning.Preset.allCases, id: \.self) { preset in
                        Button(preset.title) {
                            develop.applyTools(String(localized: "Toning: \(preset.title)")) { recipe in
                                var group = recipe.monochrome ?? .init()
                                group.toning = preset.toning
                                recipe.monochrome = group
                            }
                        }
                    }
                } label: {
                    Text(EditRecipe.Toning.Preset.allCases.first { $0.toning == toning }?.title
                         ?? String(localized: "Custom"))
                        .font(.callout)
                }
                .menuStyle(.button)
                .fixedSize()
                Spacer(minLength: 4)
            }
            ToningSwatches(current: toning) { preset in
                develop.applyTools(String(localized: "Toning: \(preset.title)")) { recipe in
                    var group = recipe.monochrome ?? .init()
                    group.toning = preset.toning
                    recipe.monochrome = group
                }
            }
            EditSlider(label: "Silver Hue", value: field(\.silverHue), range: 0...360, defaultValue: defaults.silverHue,
                       gradient: hueGradient, help: "The colour the dark tones take on", onGesture: gesture)
            EditSlider(label: "Silver Strength", value: field(\.silverStrength), range: EditRecipe.Toning.strengthRange,
                       onGesture: gesture)
            EditSlider(label: "Paper Hue", value: field(\.paperHue), range: 0...360, defaultValue: defaults.paperHue,
                       gradient: hueGradient, help: "The colour the light tones take on", onGesture: gesture)
            EditSlider(label: "Paper Strength", value: field(\.paperStrength), range: EditRecipe.Toning.strengthRange,
                       onGesture: gesture)
            EditSlider(label: "Balance", value: field(\.balance), range: EditRecipe.Toning.balanceRange,
                       help: "How far up the tones the silver's colour reaches", onGesture: gesture)
        }
    }
}

/// The presets as strips of their own grey scale, black to white: what each
/// does to the print, before choosing it. Rendered once by the engine's
/// toning kernel.
struct ToningSwatches: View {
    let current: EditRecipe.Toning
    let choose: (EditRecipe.Toning.Preset) -> Void

    private static var cache: [EditRecipe.Toning.Preset: CGImage] = [:]
    @State private var images: [EditRecipe.Toning.Preset: CGImage] = Self.cache

    var body: some View {
        LazyVGrid(columns: Array(repeating: GridItem(.flexible(), spacing: 6), count: 4), spacing: 6) {
            ForEach(EditRecipe.Toning.Preset.allCases, id: \.self) { preset in
                let selected = preset.toning == current
                Button { choose(preset) } label: {
                    Group {
                        if let image = images[preset] {
                            Image(decorative: image, scale: 1).resizable().interpolation(.high)
                        } else {
                            Color.gray
                        }
                    }
                    .frame(height: 16)
                    .clipShape(RoundedRectangle(cornerRadius: 3))
                    .overlay(RoundedRectangle(cornerRadius: 3)
                        .strokeBorder(selected ? Color.accentColor : Color.primary.opacity(0.2), lineWidth: selected ? 2 : 1))
                }
                .buttonStyle(.plain)
                .help(preset.title)
                .accessibilityLabel(Text(preset.title))
                .accessibilityAddTraits(selected ? .isSelected : [])
            }
        }
        .padding(.leading, EditLabelWidth.width + 8)
        .task {
            guard images.count < EditRecipe.Toning.Preset.allCases.count else { return }
            if Self.cache.count == EditRecipe.Toning.Preset.allCases.count {
                images = Self.cache
                return
            }
            let rendered = await Self.renderAll()
            guard !Task.isCancelled else { return }
            Self.cache = rendered
            images = rendered
        }
    }

    @concurrent
    private static func renderAll() async -> [EditRecipe.Toning.Preset: CGImage] {
        let engine = DevelopEngine()
        var result: [EditRecipe.Toning.Preset: CGImage] = [:]
        for preset in EditRecipe.Toning.Preset.allCases {
            if let image = engine.toningSwatch(preset.toning, width: 96, height: 4) {
                result[preset] = image
            }
        }
        return result
    }
}

extension EditRecipe.Toning.Preset {
    var title: String {
        switch self {
        case .neutral: String(localized: "Neutral")
        case .selenium: String(localized: "Selenium")
        case .sepia: String(localized: "Sepia")
        case .gold: String(localized: "Gold")
        case .cyanotype: String(localized: "Cyanotype")
        case .platinum: String(localized: "Platinum")
        case .coffee: String(localized: "Coffee")
        case .copper: String(localized: "Copper")
        }
    }
}
