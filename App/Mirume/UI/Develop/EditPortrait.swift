import MirumeCore
import MirumeDB
import MirumeDevelop
import SwiftUI

/// The Portrait tab: retouching as layers (docs/DEVELOP.md, Phase 7).
///
/// Every slider belongs to one face part and keeps exactly one ordinary
/// layer, "Portrait · Skin" (and " · Face 2" when a single face is chosen),
/// whose mask is that part and whose adjustments are the slider values. The
/// layers show up in Layers & Masks like any other and can be refined or
/// removed there. All sliders of a part back at 0 removes its layer.
struct PortraitTab: View {
    @Environment(DevelopModel.self) private var develop

    @State private var faces: [FaceMaskStore.Face]?
    @State private var isFinding = false
    /// Vision's index of the chosen face; nil is every face.
    @State private var face: Int?
    /// Immich's names for Vision's face indices, once they arrive.
    @State private var names: [Int: String] = [:]

    var body: some View {
        if develop.isVideo {
            PanelHint(text: Text("Portrait retouching is for photos."))
        } else {
            content
                .task(id: develop.target?.id) { await restore() }
        }
    }

    @ViewBuilder
    private var content: some View {
        ToolSection(title: "Faces", id: "portraitFaces") {
            HStack {
                Button {
                    Task { await find() }
                } label: {
                    if isFinding {
                        ProgressView().controlSize(.small)
                    } else {
                        Label("Find Faces", systemImage: "face.dashed")
                    }
                }
                .disabled(develop.source == nil || isFinding)
                .help(develop.source == nil ? "Open the photo to find its faces" : "Find the faces in this photo")
                Spacer()
                if let faces {
                    Text(faces.isEmpty ? "No faces found"
                         : (faces.count == 1 ? "1 face" : "\(faces.count) faces"))
                        .font(.callout)
                        .foregroundStyle(.secondary)
                }
            }
            if let faces, faces.count > 1 {
                Picker("Face", selection: $face) {
                    Text("All Faces").tag(Int?.none)
                    // Labelled left to right; the tag stays Vision's index.
                    ForEach(order(of: faces), id: \.index) { entry in
                        Text(names[entry.index] ?? String(localized: "Face \(entry.position + 1)"))
                            .tag(Int?.some(entry.index))
                    }
                }
            }
        }

        Divider()
        blemishes

        if let faces, !faces.isEmpty {
            Divider()
            SkinPortraitTool(face: face)
            Divider()
            EyesPortraitTool(face: face)
            Divider()
            IrisesPortraitTool(face: face)
            Divider()
            TeethPortraitTool(face: face)
            Divider()
            LipsPortraitTool(face: face)
        } else if faces != nil {
            PanelHint(text: Text("Portrait tools need a face. Find Faces looks again after you change the crop or lens."))
        }
    }

    /// Blemish removal is heal: a layer, not a slider.
    @ViewBuilder
    private var blemishes: some View {
        ToolSection(title: "Blemishes", id: "portraitBlemishes") {
            Text("Remove blemishes and dust with a Heal layer in Layers & Masks.")
                .font(.callout)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            Button("Add Heal Layer", systemImage: "bandage") {
                develop.addRetouchLayer(.heal)
            }
            .controlSize(.small)
            .disabled(develop.source == nil)
        }
    }

    /// Vision indices with their left-to-right position.
    private func order(of faces: [FaceMaskStore.Face]) -> [(index: Int, position: Int)] {
        faces.indices.sorted { faces[$0].bounds.midX < faces[$1].bounds.midX }
            .enumerated().map { (index: $0.element, position: $0.offset) }
    }

    // MARK: Finding

    /// Faces already found for this picture (or for a photo that already has
    /// portrait layers) show without a click.
    private func restore() async {
        face = nil
        faces = nil
        names = [:]
        guard let source = develop.source else { return }
        let lens = develop.recipe.normalized.lens
        if let known = FaceMaskStore.shared.faces(in: source, lens: lens) {
            faces = known
            await fetchNames(for: known, source: source)
        } else if develop.layers.contains(where: { $0.isPortrait }) {
            await find()
        }
    }

    private func find() async {
        guard let source = develop.source else { return }
        isFinding = true
        defer { isFinding = false }
        let lens = develop.recipe.normalized.lens
        let found = await Self.detect(source: source, lens: lens)
        guard develop.source === source else { return }
        faces = found
        if let chosen = face, !found.indices.contains(chosen) { face = nil }
        // Layers already naming a face want their masks drawn.
        develop.masksChanged()
        await fetchNames(for: found, source: source)
    }

    /// Asks Immich who these faces are. After the faces show, never before;
    /// any failure leaves the "Face N" labels.
    private func fetchNames(for found: [FaceMaskStore.Face], source: DevelopSource) async {
        guard found.count > 1 else { return }
        let fetched = await develop.immichFaceNames(boxes: found.map(\.bounds))
        guard develop.source === source, faces == found else { return }
        names = fetched
    }

    @concurrent
    private static func detect(source: DevelopSource, lens: EditRecipe.LensCorrection?) async -> [FaceMaskStore.Face] {
        await FaceMaskStore.shared.detect(in: source, lens: lens)
        return FaceMaskStore.shared.faces(in: source, lens: lens) ?? []
    }
}

// MARK: - A part's layer

extension DevelopModel {
    /// The layer the Portrait tab keeps for a part (and face), if any.
    func portraitLayer(_ part: EditRecipe.FaceRegion.Part, face: Int?) -> EditRecipe.Layer? {
        let region = EditRecipe.FaceRegion(part: part, face: face)
        return layers.first { layer in
            guard layer.isPortrait, case .face(let r) = layer.mask.components[0].shape else { return false }
            return r == region
        }
    }

    /// "Portrait · Eyes · Face 2", numbered left to right as the face
    /// picker shows it. The mask keeps Vision's index; this is only the label.
    func portraitName(_ part: EditRecipe.FaceRegion.Part, face: Int?) -> String {
        var name = "Portrait · \(part.title)"
        guard let face else { return name }
        var number = face + 1
        if let source, let faces = FaceMaskStore.shared.faces(in: source, lens: recipe.normalized.lens),
           let position = faces.indices.sorted(by: { faces[$0].bounds.midX < faces[$1].bounds.midX }).firstIndex(of: face) {
            number = position + 1
        }
        name += " · Face \(number)"
        return name
    }

    /// Writes slider values into the part's layer, creating it on the first
    /// non-zero value and removing it when everything is back at zero.
    /// Live: the caller brackets a drag with begin/endGesture, so the whole
    /// drag, creation included, is one undo step.
    func setPortrait(_ part: EditRecipe.FaceRegion.Part, face: Int?, _ values: PortraitAdjustments) {
        let region = EditRecipe.FaceRegion(part: part, face: face)
        let adjustments = values.adjustments(for: part)
        let neutral = values.isNeutral(for: part)
        let existed = portraitLayer(part, face: face) != nil
        edit { recipe in
            var layers = recipe.layers ?? []
            let index = layers.firstIndex { layer in
                guard layer.isPortrait, case .face(let r) = layer.mask.components[0].shape else { return false }
                return r == region
            }
            if let index {
                if neutral {
                    layers.remove(at: index)
                } else {
                    layers[index].adjustments = adjustments
                }
            } else if !neutral {
                layers.append(EditRecipe.Layer(
                    name: portraitName(part, face: face),
                    mask: .init(components: [.init(.face(region))]),
                    adjustments: adjustments))
            }
            recipe.layers = layers.isEmpty ? nil : layers
        }
        if !existed, portraitLayer(part, face: face) != nil { masksChanged() }
    }
}

// MARK: - Parts

/// One part's section: its sliders, bound to its layer.
private struct PartSection<Content: View>: View {
    let part: EditRecipe.FaceRegion.Part
    let face: Int?
    let id: String
    @ViewBuilder let content: (PortraitAdjustments, @escaping (String, Double) -> Void, @escaping (Bool) -> Void) -> Content

    @Environment(DevelopModel.self) private var develop

    var body: some View {
        let layer = develop.portraitLayer(part, face: face)
        let values = PortraitAdjustments.read(part, from: layer?.adjustments)
        ToolSection(
            title: LocalizedStringKey(part.title), id: id, isModified: layer != nil,
            onReset: {
                guard let layer else { return }
                develop.apply(String(localized: "Reset Portrait")) { recipe in
                    recipe.layers?.removeAll { $0.id == layer.id }
                    if recipe.layers?.isEmpty == true { recipe.layers = nil }
                }
            }
        ) {
            content(
                values,
                { key, value in
                    var next = PortraitAdjustments.read(part, from: develop.portraitLayer(part, face: face)?.adjustments)
                    next[key] = value
                    develop.setPortrait(part, face: face, next)
                },
                develop.gesture(String(localized: "Portrait · \(part.title)"))
            )
        }
    }
}

private struct SkinPortraitTool: View {
    let face: Int?
    var body: some View {
        PartSection(part: .skin, face: face, id: "portraitSkin") { values, set, gesture in
            EditSlider(label: "Smoothing", value: Binding(get: { values["smoothing"] }, set: { set("smoothing", $0) }),
                       range: 0...100, help: "Softens blotches and uneven tone, keeping pores", onGesture: gesture)
            EditSlider(label: "Texture", value: Binding(get: { values["texture"] }, set: { set("texture", $0) }),
                       range: 0...100, defaultValue: PortraitAdjustments.defaultTexture, help: "How much fine skin texture survives smoothing", onGesture: gesture)
            EditSlider(label: "Even Tone", value: Binding(get: { values["evenTone"] }, set: { set("evenTone", $0) }),
                       range: 0...100, help: "Pulls the skin colour toward an even tone", onGesture: gesture)
        }
    }
}

private struct EyesPortraitTool: View {
    let face: Int?
    var body: some View {
        PartSection(part: .eyes, face: face, id: "portraitEyes") { values, set, gesture in
            EditSlider(label: "Brighten", value: Binding(get: { values["brighten"] }, set: { set("brighten", $0) }),
                       range: 0...100, help: "Brightens the eyes", onGesture: gesture)
            EditSlider(label: "Whiten", value: Binding(get: { values["whiten"] }, set: { set("whiten", $0) }),
                       range: 0...100, onGesture: gesture)
        }
    }
}

private struct IrisesPortraitTool: View {
    let face: Int?
    var body: some View {
        PartSection(part: .irises, face: face, id: "portraitIrises") { values, set, gesture in
            EditSlider(label: "Enhance", value: Binding(get: { values["enhance"] }, set: { set("enhance", $0) }),
                       range: 0...100, help: "Adds clarity and colour to the irises", onGesture: gesture)
        }
    }
}

private struct TeethPortraitTool: View {
    let face: Int?
    var body: some View {
        PartSection(part: .teeth, face: face, id: "portraitTeeth") { values, set, gesture in
            EditSlider(label: "Whiten", value: Binding(get: { values["whiten"] }, set: { set("whiten", $0) }),
                       range: 0...100, onGesture: gesture)
        }
    }
}

private struct LipsPortraitTool: View {
    let face: Int?
    var body: some View {
        PartSection(part: .lips, face: face, id: "portraitLips") { values, set, gesture in
            EditSlider(label: "Saturation", value: Binding(get: { values["saturation"] }, set: { set("saturation", $0) }),
                       range: -100...100, onGesture: gesture)
        }
    }
}
