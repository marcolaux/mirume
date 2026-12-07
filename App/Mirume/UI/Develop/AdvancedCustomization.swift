import MirumeCore
import MirumeDevelop
import SwiftUI

// Advanced's layout editing (docs/EDIT-MODES-PLAN.md, "Decided 2026-11-30
// (late)"): its unit is the tool, a `ToolSection`, by the ids
// `AdvancedTools` lists per tab. A tool taken out stays out until it is in
// use — a style, a paste or a snapshot that sets it brings it back, marked,
// with Keep in Advanced.

/// A leading-aligned stack without spacing that draws two rules in a row as
/// one: a tool taken out of a tab leaves the dividers either side of it
/// adjacent, and a doubled hairline reads as a mistake.
///
/// A subview at most 1.5 pt tall is a rule; one that follows a rule with
/// nothing taller between them is laid over it instead of below. Nothing
/// else moves.
struct RuleCollapsingStack: Layout {
    private static let ruleHeight: CGFloat = 1.5

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        var height: CGFloat = 0
        var width: CGFloat = 0
        var afterRule = false
        for subview in subviews {
            let size = subview.sizeThatFits(ProposedViewSize(width: proposal.width, height: nil))
            width = max(width, size.width)
            guard size.height > 0 else { continue }
            let isRule = size.height <= Self.ruleHeight
            if isRule, afterRule { continue }
            afterRule = isRule
            height += size.height
        }
        return CGSize(width: proposal.width ?? width, height: height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var y = bounds.minY
        var lastRule: CGFloat?
        for subview in subviews {
            let size = subview.sizeThatFits(ProposedViewSize(width: bounds.width, height: nil))
            let isRule = size.height > 0 && size.height <= Self.ruleHeight
            let top = isRule ? (lastRule ?? y) : y
            subview.place(at: CGPoint(x: bounds.minX, y: top), anchor: .topLeading,
                          proposal: ProposedViewSize(width: bounds.width, height: size.height))
            guard size.height > 0 else { continue }
            if isRule {
                if lastRule == nil {
                    lastRule = y
                    y += size.height
                }
            } else {
                lastRule = nil
                y += size.height
            }
        }
    }
}

/// Under the header of an Advanced tool shown only because it is in use:
/// says so, with Keep in Advanced.
struct AdvancedRevealedNote: View {
    let tool: String

    @Environment(DevelopModel.self) private var develop

    var body: some View {
        HStack(spacing: 8) {
            Text("Shown because it is in use")
                .font(.caption)
                .foregroundStyle(.secondary)
                .lineLimit(2)
                .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 4)
            Button { develop.keepInAdvanced(tool) } label: {
                Label("Keep", systemImage: "pin")
                    .font(.caption)
            }
            .buttonStyle(.borderless)
            .help("Keep in Advanced")
        }
    }
}

/// The foot of an Advanced tab: Customize Controls, and while the layouts
/// are being edited, this tab's Add Control menu.
struct AdvancedCustomizeFooter: View {
    let tab: EditTab

    @Environment(DevelopModel.self) private var develop

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if develop.isCustomizingControls {
                let removed = AdvancedTools.tools(in: tab.easyTab).filter { develop.advancedRemovedTools.contains($0) }
                if !removed.isEmpty {
                    Menu {
                        ForEach(removed, id: \.self) { tool in
                            Button(AdvancedToolTitles.title(of: tool)) { develop.keepInAdvanced(tool) }
                        }
                    } label: {
                        Label("Add Control", systemImage: "plus")
                    }
                    .menuStyle(.button)
                    .controlSize(.small)
                    .fixedSize()
                    .padding(.horizontal, 14)
                    .padding(.top, 10)
                }
            }
            CustomizeControlsFooter()
        }
    }
}

/// Advanced's tool titles by `ToolSection` id, for its Add Control menu.
enum AdvancedToolTitles {
    static func title(of tool: String) -> String {
        switch tool {
        case "base": String(localized: "Base Characteristics")
        case "logInterpretation": String(localized: "Log Footage")
        case "styles": String(localized: "Styles & Adjustments")
        case "monochromeStyles": String(localized: "Black & White Styles")
        case "rotation": String(localized: "Rotation & Flip")
        case "crop": String(localized: "Crop")
        case "keystone": String(localized: "Keystone")
        case "lens": String(localized: "Lens Correction")
        case "wb": String(localized: "White Balance")
        case "exposure": String(localized: "Exposure")
        case "hdr": String(localized: "High Dynamic Range")
        case "adaptiveTone": String(localized: "Adaptive Tone")
        case "levels": String(localized: "Levels")
        case "curve": String(localized: "Curve")
        case "protection": String(localized: "Tonality Protection")
        case "clarity": String(localized: "Clarity")
        case "dehaze": String(localized: "Dehaze")
        case "vignette": String(localized: "Vignetting")
        case "burnEdges": String(localized: "Burn Edges")
        case "colorBalance": String(localized: "Color Balance")
        case "colorEditor": String(localized: "Color Editor")
        case "blackAndWhite": String(localized: "Black & White")
        case "tonalStructure": String(localized: "Structure")
        case "toning": String(localized: "Toning")
        case "matchLook": String(localized: "Match a Look")
        case "lutStack": String(localized: "Applied Looks")
        case "lutLibrary": String(localized: "Library")
        case "portraitFaces": String(localized: "Faces")
        case "portraitBlemishes": String(localized: "Blemishes")
        case "portraitSkin": String(localized: "Skin")
        case "portraitEyes": String(localized: "Eyes")
        case "portraitIrises": String(localized: "Irises")
        case "portraitTeeth": String(localized: "Teeth")
        case "portraitLips": String(localized: "Lips")
        case "sharpening": String(localized: "Sharpening")
        case "noiseReduction": String(localized: "Noise Reduction")
        case "grain": String(localized: "Film Grain")
        case "moire": String(localized: "Moiré")
        case "purpleFringe": String(localized: "Purple Fringing")
        default: tool
        }
    }
}

extension EditTab {
    var easyTab: EasyEdit.Tab {
        switch self {
        case .base: .base
        case .geometry: .geometry
        case .adjust: .adjust
        case .color: .color
        case .looks: .looks
        case .portrait: .portrait
        case .detail: .detail
        }
    }
}
