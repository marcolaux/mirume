import MirumeCore
import SwiftUI

// Phase 3's tools, in Capture One's order: Sharpening, Noise Reduction, Film
// Grain, Moiré and Purple Fringing on the Detail tab; Clarity, Dehaze and
// Vignetting under Exposure & Tone; Keystone and Lens Correction under Crop &
// Rotation. Each tool is its own small view, so a drag re-evaluates one
// section, not the tab.

// MARK: - Detail tab

struct DetailTools: View {
    @Environment(DevelopModel.self) private var develop

    var body: some View {
        // A clip takes grain only (seeded per frame, so it moves like film);
        // the rest is per-still work.
        if develop.isVideo {
            FilmGrainTool()
        } else {
            stillTools
        }
    }

    @ViewBuilder
    private var stillTools: some View {
        SharpeningTool()
        Divider()
        NoiseReductionTool()
        Divider()
        FilmGrainTool()
        // Moiré and fringing are colour artefacts of a filter array and a
        // lens; a monochrome sensor's file has neither to remove.
        if !develop.isMonochromeSensor {
            Divider()
            MoireTool()
            Divider()
            PurpleFringingTool()
        }
    }
}

private struct SharpeningTool: View {
    @Environment(DevelopModel.self) private var develop

    var body: some View {
        let gesture = develop.gesture(String(localized: "Sharpening"))
        let defaults = EditRecipe.Sharpening()
        ToolSection(title: "Sharpening", id: "sharpening", isModified: develop.toolRecipe.normalized.sharpening != nil,
                    onReset: { develop.applyTools(String(localized: "Reset Sharpening")) { $0.sharpening = nil } }) {
            EditSlider(label: "Amount", value: develop.binding(\.sharpening, default: .init(), \.amount),
                       range: EditRecipe.Sharpening.amountRange, onGesture: gesture)
            EditSlider(label: "Radius", value: develop.binding(\.sharpening, default: .init(), \.radius),
                       range: EditRecipe.Sharpening.radiusRange, defaultValue: defaults.radius, precision: 1,
                       help: "How wide the sharpening spreads, in pixels", onGesture: gesture)
            EditSlider(label: "Threshold", value: develop.binding(\.sharpening, default: .init(), \.threshold),
                       range: EditRecipe.Sharpening.thresholdRange, defaultValue: defaults.threshold, precision: 1,
                       help: "Contrast below which nothing is sharpened", onGesture: gesture)
            EditSlider(label: "Halo Suppression", value: develop.binding(\.sharpening, default: .init(), \.haloSuppression),
                       range: 0...100, help: "Limits bright and dark halos along strong edges", onGesture: gesture)
        }
    }
}

private struct NoiseReductionTool: View {
    @Environment(DevelopModel.self) private var develop

    /// A nil field is the decoder's own reduction for a RAW (none for a
    /// still): the slider stands there, and double-click returns there.
    var body: some View {
        let gesture = develop.gesture(String(localized: "Noise Reduction"))
        let defaults = develop.noiseDefaults
        ToolSection(title: "Noise Reduction", id: "noiseReduction", isModified: develop.toolRecipe.normalized.noiseReduction != nil,
                    onReset: { develop.applyTools(String(localized: "Reset Noise Reduction")) { $0.noiseReduction = nil } }) {
            EditSlider(label: "Luminance", value: binding(\.luminance, default: defaults.luminance), range: 0...100,
                       defaultValue: defaults.luminance, onGesture: gesture)
            // No colour, no colour noise.
            if !develop.isMonochromeSensor {
                EditSlider(label: "Color", value: binding(\.color, default: defaults.color), range: 0...100,
                           defaultValue: defaults.color, onGesture: gesture)
            }
            EditSlider(label: "Details", value: binding(\.detail, default: defaults.detail), range: 0...100,
                       defaultValue: defaults.detail, help: "How much fine detail luminance noise reduction keeps", onGesture: gesture)
        }
    }

    /// Writing the decoder's default back stores nil, so a double-click
    /// really returns the field to the decoder.
    private func binding(_ field: WritableKeyPath<EditRecipe.NoiseReduction, Double?>, default fallback: Double) -> Binding<Double> {
        Binding(
            get: { (develop.toolRecipe.noiseReduction ?? .init())[keyPath: field] ?? fallback },
            set: { value in
                develop.editTools { recipe in
                    var next = recipe.noiseReduction ?? .init()
                    next[keyPath: field] = abs(value - fallback) < 1e-9 ? nil : value
                    recipe.noiseReduction = next
                }
            }
        )
    }
}

private struct FilmGrainTool: View {
    @Environment(DevelopModel.self) private var develop

    var body: some View {
        let gesture = develop.gesture(String(localized: "Film Grain"))
        let defaults = EditRecipe.Grain()
        ToolSection(title: "Film Grain", id: "grain", isModified: develop.toolRecipe.normalized.grain != nil,
                    onReset: { develop.applyTools(String(localized: "Reset Film Grain")) { $0.grain = nil } }) {
            Picker("Type", selection: Binding(
                get: { (develop.toolRecipe.grain ?? .init()).kind },
                set: { kind in develop.applyTools(String(localized: "Film Grain")) { recipe in
                    var next = recipe.grain ?? .init()
                    next.kind = kind
                    recipe.grain = next
                } }
            )) {
                Text("Fine").tag(EditRecipe.Grain.Kind.fine)
                Text("Soft").tag(EditRecipe.Grain.Kind.soft)
                Text("Harsh").tag(EditRecipe.Grain.Kind.harsh)
                Text("Film").tag(EditRecipe.Grain.Kind.film)
            }
            EditSlider(label: "Impact", value: develop.binding(\.grain, default: .init(), \.amount),
                       range: 0...100, help: "How strong the grain is", onGesture: gesture)
            EditSlider(label: "Granularity", value: develop.binding(\.grain, default: .init(), \.granularity),
                       range: 0...100, defaultValue: defaults.granularity, help: "The size of the grain", onGesture: gesture)
            if (develop.toolRecipe.grain ?? .init()).kind == .film {
                EditSlider(label: "Hardness", value: develop.binding(\.grain, default: .init(), \.hardness),
                           range: -100...100, help: "Soft clumps to the left, crisp points to the right",
                           onGesture: gesture)
            }
        }
    }
}

private struct MoireTool: View {
    @Environment(DevelopModel.self) private var develop

    var body: some View {
        ToolSection(title: "Moiré", id: "moire", isModified: develop.toolRecipe.normalized.moire != nil,
                    onReset: { develop.applyTools(String(localized: "Reset Moiré")) { $0.moire = nil } }) {
            if develop.isRAW {
                let fallback = develop.moireDefault
                EditSlider(label: "Amount", value: Binding(
                    get: { develop.toolRecipe.moire?.amount ?? fallback },
                    set: { value in develop.editTools { recipe in
                        // The decoder's default back is nil: "leave it to the decoder".
                        recipe.moire = .init(amount: abs(value - fallback) < 1e-9 ? nil : value)
                    } }
                ), range: 0...100, defaultValue: fallback, onGesture: develop.gesture(String(localized: "Moiré")))
            } else {
                PanelHint(text: Text("Moiré reduction applies to RAW files."))
            }
        }
    }
}

private struct PurpleFringingTool: View {
    @Environment(DevelopModel.self) private var develop

    var body: some View {
        ToolSection(title: "Purple Fringing", id: "purpleFringe", isModified: develop.toolRecipe.normalized.purpleFringe != nil,
                    onReset: { develop.applyTools(String(localized: "Reset Purple Fringing")) { $0.purpleFringe = nil } }) {
            EditSlider(label: "Amount", value: develop.binding(\.purpleFringe, default: .init(), \.amount),
                       range: 0...100, onGesture: develop.gesture(String(localized: "Purple Fringing")))
        }
    }
}

// MARK: - Exposure & Tone tab additions

/// Clarity, Dehaze and Vignetting, appended to the Exposure & Tone tab.
struct ToneDetailTools: View {
    @Environment(DevelopModel.self) private var develop

    var body: some View {
        ClarityTool()
        Divider()
        DehazeTool()
        // Vignetting frames the picture: not a layer tool.
        if develop.canUse(.vignette) {
            Divider()
            VignettingTool()
        }
        if develop.canUse(.burnEdges) {
            Divider()
            BurnEdgesTool()
        }
    }
}

/// Burn Edges: each border of the print darkened by itself. One border is
/// shown at a time, or all four set together.
private struct BurnEdgesTool: View {
    @Environment(DevelopModel.self) private var develop
    @AppStorage("burnEdgesSide") private var sideRaw = Side.all.rawValue

    enum Side: String, CaseIterable {
        case all, left, top, right, bottom

        var paths: [WritableKeyPath<EditRecipe.BurnEdges, EditRecipe.BurnEdges.Edge>] {
            switch self {
            case .all: [\.left, \.top, \.right, \.bottom]
            case .left: [\.left]
            case .top: [\.top]
            case .right: [\.right]
            case .bottom: [\.bottom]
            }
        }
    }

    private var side: Side { Side(rawValue: sideRaw) ?? .all }

    /// The chosen border's value; for "All", the left one's, which the
    /// other three follow as soon as a slider moves.
    private func field(_ path: WritableKeyPath<EditRecipe.BurnEdges.Edge, Double>) -> Binding<Double> {
        let side = side
        return Binding(
            get: {
                let group = develop.toolRecipe.burnEdges ?? .init()
                return side.paths.first.map { group[keyPath: $0][keyPath: path] } ?? 0
            },
            set: { value in develop.editTools { recipe in
                var group = recipe.burnEdges ?? .init()
                for edge in side.paths { group[keyPath: edge][keyPath: path] = value }
                recipe.burnEdges = group
            } })
    }

    var body: some View {
        let gesture = develop.gesture(String(localized: "Burn Edges"))
        let defaults = EditRecipe.BurnEdges.Edge()
        ToolSection(title: "Burn Edges", id: "burnEdges",
                    isModified: develop.toolRecipe.normalized.burnEdges != nil,
                    onReset: { develop.applyTools(String(localized: "Reset Burn Edges")) { $0.burnEdges = nil } }) {
            // Symbols, not words: five German words made the control 280 pt
            // wide, 8 more than the column, and a child that cannot shrink
            // widens the whole panel (it was laid out 314 pt wide in its
            // 300 pt and cut off on both sides, measured 2026-11-30).
            Picker("Edge", selection: $sideRaw) {
                Image(systemName: "square").accessibilityLabel(Text("All")).tag(Side.all.rawValue)
                Image(systemName: "arrow.left.to.line").accessibilityLabel(Text("Left")).tag(Side.left.rawValue)
                Image(systemName: "arrow.up.to.line").accessibilityLabel(Text("Top")).tag(Side.top.rawValue)
                Image(systemName: "arrow.right.to.line").accessibilityLabel(Text("Right")).tag(Side.right.rawValue)
                Image(systemName: "arrow.down.to.line").accessibilityLabel(Text("Bottom")).tag(Side.bottom.rawValue)
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            .controlSize(.small)
            .help("Which border the sliders below set")
            EditSlider(label: "Strength", value: field(\.strength), range: EditRecipe.BurnEdges.range,
                       help: "How dark the border gets; 100 is black", onGesture: gesture)
            EditSlider(label: "Size", value: field(\.size), range: EditRecipe.BurnEdges.range, defaultValue: defaults.size,
                       help: "How far into the picture the darkening reaches", onGesture: gesture)
            EditSlider(label: "Transition", value: field(\.transition), range: EditRecipe.BurnEdges.range,
                       defaultValue: defaults.transition, help: "From a hard line to a long, soft ramp", onGesture: gesture)
        }
    }
}

private struct ClarityTool: View {
    @Environment(DevelopModel.self) private var develop

    var body: some View {
        let gesture = develop.gesture(String(localized: "Clarity"))
        ToolSection(title: "Clarity", id: "clarity", isModified: develop.toolRecipe.normalized.clarity != nil,
                    onReset: { develop.applyTools(String(localized: "Reset Clarity")) { $0.clarity = nil } }) {
            Picker("Method", selection: Binding(
                get: { (develop.toolRecipe.clarity ?? .init()).method },
                set: { method in develop.applyTools(String(localized: "Clarity")) { recipe in
                    var next = recipe.clarity ?? .init()
                    next.method = method
                    recipe.clarity = next
                } }
            )) {
                Text("Natural").tag(EditRecipe.Clarity.Method.natural)
                Text("Punch").tag(EditRecipe.Clarity.Method.punch)
                Text("Neutral").tag(EditRecipe.Clarity.Method.neutral)
            }
            EditSlider(label: "Clarity", value: develop.binding(\.clarity, default: .init(), \.clarity),
                       range: -100...100, onGesture: gesture)
            if !develop.isVideo {
                EditSlider(label: "Structure", value: develop.binding(\.clarity, default: .init(), \.structure),
                           range: -100...100, help: "Contrast of fine detail and texture", onGesture: gesture)
            }
        }
    }
}

private struct DehazeTool: View {
    @Environment(DevelopModel.self) private var develop

    var body: some View {
        ToolSection(title: "Dehaze", id: "dehaze", isModified: develop.toolRecipe.normalized.dehaze != nil,
                    onReset: { develop.applyTools(String(localized: "Reset Dehaze")) { $0.dehaze = nil } }) {
            EditSlider(label: "Amount", value: develop.binding(\.dehaze, default: .init(), \.amount),
                       range: -100...100, onGesture: develop.gesture(String(localized: "Dehaze")))
        }
    }
}

private struct VignettingTool: View {
    @Environment(DevelopModel.self) private var develop
    @AppStorage("vignettingMore") private var showMore = false

    var body: some View {
        let gesture = develop.gesture(String(localized: "Vignetting"))
        let defaults = EditRecipe.Vignette()
        ToolSection(title: "Vignetting", id: "vignette", isModified: develop.toolRecipe.normalized.vignette != nil,
                    onReset: { develop.applyTools(String(localized: "Reset Vignetting")) { $0.vignette = nil } }) {
            EditSlider(label: "Amount", value: develop.binding(\.vignette, default: .init(), \.amount),
                       range: -100...100, onGesture: gesture)
            // A row of its own, not a `DisclosureGroup`: that one hangs its
            // triangle out to the left of the column, into the panel's margin.
            Button {
                showMore.toggle()
            } label: {
                HStack(spacing: 4) {
                    Image(systemName: showMore ? "chevron.down" : "chevron.right")
                        .font(.caption2.weight(.semibold))
                        .frame(width: 10)
                    Text("More")
                }
                .font(.callout)
                .foregroundStyle(.secondary)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityValue(Text(showMore ? "Expanded" : "Collapsed"))
            if showMore {
                VStack(spacing: 8) {
                    EditSlider(label: "Midpoint", value: develop.binding(\.vignette, default: .init(), \.midpoint),
                               range: 0...100, defaultValue: defaults.midpoint, help: "Where the vignette starts, from the centre to the corner", onGesture: gesture)
                    EditSlider(label: "Roundness", value: develop.binding(\.vignette, default: .init(), \.roundness),
                               range: -100...100, help: "−100 follows the frame, 100 is a circle", onGesture: gesture)
                    EditSlider(label: "Feather", value: develop.binding(\.vignette, default: .init(), \.feather),
                               range: 0...100, defaultValue: defaults.feather, help: "How soft the transition is", onGesture: gesture)
                    EditSlider(label: "Centre X", value: develop.binding(\.vignette, default: .init(), \.centerX),
                               range: EditRecipe.Vignette.centerRange,
                               help: "Moves the vignette's centre left or right, as far as the frame's border", onGesture: gesture)
                    EditSlider(label: "Centre Y", value: develop.binding(\.vignette, default: .init(), \.centerY),
                               range: EditRecipe.Vignette.centerRange,
                               help: "Moves the vignette's centre down or up, as far as the frame's border", onGesture: gesture)
                }
                .font(.callout)
            }
        }
    }
}

// MARK: - Crop & Rotation tab additions

/// Keystone and Lens Correction, appended to the Crop & Rotation tab.
struct OpticsTools: View {
    @Environment(DevelopModel.self) private var develop

    var body: some View {
        // Perspective and lens work is for stills.
        if !develop.isVideo {
            Divider()
            KeystoneTool()
            Divider()
            LensCorrectionTool()
        }
    }
}

private struct KeystoneTool: View {
    @Environment(DevelopModel.self) private var develop

    var body: some View {
        let gesture = develop.gesture(String(localized: "Keystone"))
        let defaults = EditRecipe.Keystone()
        ToolSection(title: "Keystone", id: "keystone", isModified: develop.toolRecipe.normalized.keystone != nil,
                    onReset: { develop.applyTools(String(localized: "Reset Keystone")) { $0.keystone = nil } }) {
            OverlayToolButton(tool: .keystone, systemImage: "perspective", title: "Guides",
                              help: "Trace lines along edges that should be vertical or horizontal, then press Return",
                              disabledHelp: "Open the photo in the viewer to draw keystone guides")
            if develop.overlayTool == .keystone {
                HStack(alignment: .firstTextBaseline) {
                    Text(develop.keystoneGuides.isEmpty
                         ? "Draw along two edges that should be parallel."
                         : "Return applies, Esc cancels.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                    Spacer()
                    Button("Apply") { develop.applyKeystoneGuides() }
                        .controlSize(.small)
                        .disabled(develop.keystoneGuides.isEmpty)
                }
            }
            EditSlider(label: "Vertical", value: develop.binding(\.keystone, default: .init(), \.vertical),
                       range: -100...100, onGesture: gesture)
            EditSlider(label: "Horizontal", value: develop.binding(\.keystone, default: .init(), \.horizontal),
                       range: -100...100, onGesture: gesture)
            EditSlider(label: "Aspect", value: develop.binding(\.keystone, default: .init(), \.aspect),
                       range: 0...100, defaultValue: defaults.aspect, help: "How much of the correction's vertical stretch to keep; 100 keeps proportions natural", onGesture: gesture)
        }
    }
}

private struct LensCorrectionTool: View {
    @Environment(DevelopModel.self) private var develop

    var body: some View {
        let gesture = develop.gesture(String(localized: "Lens Correction"))
        // The camera profile's correction is a Base Characteristics value; a
        // RAW shows it here as well, and the reset covers it.
        let profileOff = develop.isRAW && develop.toolRecipe.base?.vendorLensCorrection == false
        ToolSection(title: "Lens Correction", id: "lens", isModified: develop.toolRecipe.normalized.lens != nil || profileOff,
                    onReset: { develop.applyTools(String(localized: "Reset Lens Correction")) {
                        $0.lens = nil
                        $0.base?.vendorLensCorrection = true
                    } }) {
            if develop.isRAW {
                BaseCharacteristicToggle("Lens Correction (Camera Profile)", \.vendorLensCorrection)
            }
            EditSlider(label: "Distortion", value: develop.binding(\.lens, default: .init(), \.distortion),
                       range: -100...100, help: "Straightens barrel distortion (+) or pincushion distortion (−)", onGesture: gesture)
            Text("Chromatic Aberration")
                .font(.caption)
                .foregroundStyle(.secondary)
                .padding(.top, 2)
            EditSlider(label: "Red/Cyan", value: develop.binding(\.lens, default: .init(), \.redCyan),
                       range: -100...100, help: "Corrects colour fringes between red and cyan", onGesture: gesture)
            EditSlider(label: "Blue/Yellow", value: develop.binding(\.lens, default: .init(), \.blueYellow),
                       range: -100...100, help: "Corrects colour fringes between blue and yellow", onGesture: gesture)
            EditSlider(label: "Light Falloff", value: develop.binding(\.lens, default: .init(), \.lightFalloff),
                       range: -100...100, help: "Brightens the corners to correct the lens's light falloff", onGesture: gesture)
        }
    }
}
