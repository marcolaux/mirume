import MirumeCore
import MirumeDevelop
import SwiftUI

/// The Edit panel's Color tab: Capture One's Color Balance, Color Editor and
/// Black & White. Every control writes through `DevelopModel.edit`, bracketed
/// per gesture for undo, exactly like the tone tools.
struct ColorTools: View {
    @Environment(DevelopModel.self) private var develop

    var body: some View {
        // The LUT stack and film simulations have their own tab, Looks,
        // since 2026-11-09 (`LUTTool`).
        if develop.isMonochromeSensor {
            // One channel from the first byte: nothing to balance, edit by
            // hue or mix. The monochrome tools stand here instead.
            if develop.canUse(.monochrome) {
                MonochromeTools()
                Divider()
            }
            MonochromeSensorHint()
        } else {
            ColorBalanceTool()
            Divider()
            ColorEditorTool()
            // Black & white is a look for the whole picture, not a layer tool.
            if develop.canUse(.blackAndWhite) {
                Divider()
                BlackAndWhiteTool()
            }
            if develop.canUse(.monochrome), !develop.isVideo {
                Divider()
                MonochromeTools()
            }
        }
    }
}

/// A hue ramp at even OKLCh lightness, for hue sliders.
let hueGradient = Gradient(colors: stride(from: 0.0, through: 360, by: 30).map {
    OKLCh.color(lightness: 0.72, chroma: 0.14, hue: $0)
})

// MARK: - Color balance

private struct ColorBalanceTool: View {
    @Environment(DevelopModel.self) private var develop
    @AppStorage("colorBalanceTab") private var tabRaw = Tab.threeWay.rawValue

    enum Tab: String, CaseIterable, Identifiable {
        case master, threeWay, shadows, midtones, highlights
        var id: String { rawValue }
        var title: LocalizedStringKey {
            switch self {
            case .master: "Master"
            case .threeWay: "3-Way"
            case .shadows: "Shadows"
            case .midtones: "Midtones"
            case .highlights: "Highlights"
            }
        }
        var zone: WritableKeyPath<EditRecipe.ColorBalance, EditRecipe.ColorBalance.Zone>? {
            switch self {
            case .master: \.master
            case .threeWay: nil
            case .shadows: \.shadows
            case .midtones: \.midtones
            case .highlights: \.highlights
            }
        }
    }

    private var tab: Tab { Tab(rawValue: tabRaw) ?? .threeWay }

    var body: some View {
        ToolSection(title: "Color Balance", id: "colorBalance", isModified: develop.toolRecipe.normalized.colorBalance != nil,
                    onReset: { develop.applyTools(String(localized: "Reset Color Balance")) { $0.colorBalance = nil } }) {
            CompactSegments(selection: $tabRaw, options: Tab.allCases.map { ($0.rawValue, $0.title) },
                            groupLabel: "Color Balance")

            if let zone = tab.zone {
                wheel(zone, title: nil)
                    .frame(maxWidth: 220)
                    .frame(maxWidth: .infinity)
                zoneSliders(zone)
            } else {
                // Capture One's layout: midtones above, shadows and highlights below.
                VStack(spacing: 4) {
                    wheel(\.midtones, title: "Midtones").frame(width: 130)
                    HStack(spacing: 8) {
                        wheel(\.shadows, title: "Shadows")
                        wheel(\.highlights, title: "Highlights")
                    }
                }
                .frame(maxWidth: .infinity)
            }
        }
    }

    private func wheel(_ zone: WritableKeyPath<EditRecipe.ColorBalance, EditRecipe.ColorBalance.Zone>,
                       title: LocalizedStringKey?) -> some View {
        ColorWheel(
            hue: field(zone, \.hue),
            amount: field(zone, \.amount),
            saturation: field(zone, \.saturation),
            lightness: field(zone, \.lightness),
            title: title,
            onGesture: develop.gesture(String(localized: "Color Balance"))
        )
    }

    @ViewBuilder
    private func zoneSliders(_ zone: WritableKeyPath<EditRecipe.ColorBalance, EditRecipe.ColorBalance.Zone>) -> some View {
        let gesture = develop.gesture(String(localized: "Color Balance"))
        EditSlider(label: "Hue", value: field(zone, \.hue), range: 0...360, defaultValue: 0,
                   gradient: hueGradient, onGesture: gesture)
        EditSlider(label: "Amount", value: field(zone, \.amount), range: 0...100, onGesture: gesture)
        EditSlider(label: "Saturation", value: field(zone, \.saturation), range: -100...100, onGesture: gesture)
        EditSlider(label: "Lightness", value: field(zone, \.lightness), range: -100...100, onGesture: gesture)
    }

    private func field(_ zone: WritableKeyPath<EditRecipe.ColorBalance, EditRecipe.ColorBalance.Zone>,
                       _ value: WritableKeyPath<EditRecipe.ColorBalance.Zone, Double>) -> Binding<Double> {
        Binding(
            get: { (develop.toolRecipe.colorBalance ?? .init())[keyPath: zone][keyPath: value] },
            set: { new in develop.editTools { recipe in
                var balance = recipe.colorBalance ?? .init()
                balance[keyPath: zone][keyPath: value] = new
                recipe.colorBalance = balance
            } }
        )
    }
}

// MARK: - Color editor

private struct ColorEditorTool: View {
    @Environment(DevelopModel.self) private var develop
    @AppStorage("colorEditorTab") private var tabRaw = Tab.basic.rawValue
    @State private var band = EditRecipe.ColorEditor.Band.red.rawValue
    @State private var selectedRange: UUID?

    enum Tab: String, CaseIterable, Identifiable {
        case basic, advanced, skinTone
        var id: String { rawValue }
        var title: LocalizedStringKey {
            switch self {
            case .basic: "Basic"
            case .advanced: "Advanced"
            case .skinTone: "Skin Tone"
            }
        }
    }

    private var tab: Tab { Tab(rawValue: tabRaw) ?? .basic }
    private var editor: EditRecipe.ColorEditor { develop.toolRecipe.colorEditor ?? .init() }

    var body: some View {
        ToolSection(title: "Color Editor", id: "colorEditor", isModified: develop.toolRecipe.normalized.colorEditor != nil,
                    onReset: { develop.applyTools(String(localized: "Reset Color Editor")) { $0.colorEditor = nil } }) {
            CompactSegments(selection: $tabRaw, options: Tab.allCases.map { ($0.rawValue, $0.title) },
                            groupLabel: "Color Editor")

            switch tab {
            case .basic: basic
            case .advanced: advanced
            case .skinTone: skinTone
            }
        }
    }

    private func update(_ change: @escaping (inout EditRecipe.ColorEditor) -> Void) {
        develop.editTools { recipe in
            var editor = recipe.colorEditor ?? .init()
            change(&editor)
            recipe.colorEditor = editor
        }
    }

    // Basic: eight swatches, one set of sliders for the chosen one.
    @ViewBuilder
    private var basic: some View {
        let bands = EditRecipe.ColorEditor.Band.allCases
        ColorSwatchRow(
            swatches: bands.map { band in
                .init(id: band.rawValue,
                      color: OKLCh.color(lightness: 0.68, chroma: 0.15, hue: band.hue),
                      isModified: !editor[band].isIdentity,
                      help: band.title)
            },
            selection: $band
        )
        let current = EditRecipe.ColorEditor.Band(rawValue: band) ?? .red
        adjustmentSliders(
            Binding(get: { editor[current] }, set: { value in update { $0[current] = value } }),
            name: String(localized: "Color Editor")
        )
    }

    // Advanced: any number of ranges, each placed on the wheel.
    @ViewBuilder
    private var advanced: some View {
        let ranges = editor.ranges
        let index = ranges.firstIndex { $0.id == selectedRange } ?? ranges.indices.last
        if let index {
            rangeWheel(
                Binding(get: { (develop.toolRecipe.colorEditor ?? .init()).ranges[safe: index] ?? ranges[index] },
                        set: { value in update { if $0.ranges.indices.contains(index) { $0.ranges[index] = value } } }),
                others: ranges.enumerated().filter { $0.offset != index }.map { (hue: $0.element.hue, width: $0.element.width) }
            )
        } else {
            PanelHint(text: Text("Add a range to adjust any color you pick on the wheel."))
        }
        rangeList(ranges, selected: index)
        if let index, ranges.indices.contains(index) {
            let binding = Binding<EditRecipe.ColorEditor.Range>(
                get: { (develop.toolRecipe.colorEditor ?? .init()).ranges[safe: index] ?? ranges[index] },
                set: { value in update { if $0.ranges.indices.contains(index) { $0.ranges[index] = value } } })
            EditSlider(label: "Smoothness", value: binding.smoothness, range: 0...100, defaultValue: 20,
                       onGesture: develop.gesture(String(localized: "Color Editor")))
            adjustmentSliders(binding.adjustment, name: String(localized: "Color Editor"))
        }
    }

    private func rangeList(_ ranges: [EditRecipe.ColorEditor.Range], selected: Int?) -> some View {
        VStack(spacing: 2) {
            ForEach(Array(ranges.enumerated()), id: \.element.id) { offset, range in
                HStack(spacing: 8) {
                    Toggle("", isOn: Binding(
                        get: { range.isEnabled },
                        set: { on in develop.applyTools(String(localized: "Color Editor")) { recipe in
                            if recipe.colorEditor?.ranges.indices.contains(offset) == true {
                                recipe.colorEditor?.ranges[offset].isEnabled = on
                            }
                        } }))
                        .toggleStyle(.checkbox)
                        .labelsHidden()
                    Circle()
                        .fill(OKLCh.color(lightness: 0.68, chroma: 0.15, hue: range.hue))
                        .frame(width: 14, height: 14)
                    Text(verbatim: delta(range.adjustment))
                        .font(.caption.monospacedDigit())
                        .foregroundStyle(.secondary)
                    Spacer()
                }
                .padding(.horizontal, 6)
                .padding(.vertical, 3)
                .background(offset == selected ? AnyShapeStyle(.quaternary) : AnyShapeStyle(.clear),
                            in: RoundedRectangle(cornerRadius: 5))
                .contentShape(Rectangle())
                .onTapGesture { selectedRange = range.id }
            }
            HStack {
                Button {
                    let hue = selected.map { (ranges[$0].hue + 60).truncatingRemainder(dividingBy: 360) } ?? 30
                    let range = EditRecipe.ColorEditor.Range(hue: hue)
                    develop.applyTools(String(localized: "Add Color Range")) { recipe in
                        var editor = recipe.colorEditor ?? .init()
                        editor.ranges.append(range)
                        recipe.colorEditor = editor
                    }
                    selectedRange = range.id
                } label: { Image(systemName: "plus") }
                .help("Add Color Range")
                .accessibilityLabel(Text("Add Color Range"))
                Button {
                    guard let selected else { return }
                    develop.applyTools(String(localized: "Remove Color Range")) { recipe in
                        if recipe.colorEditor?.ranges.indices.contains(selected) == true {
                            recipe.colorEditor?.ranges.remove(at: selected)
                        }
                    }
                    selectedRange = nil
                } label: { Image(systemName: "minus") }
                .disabled(selected == nil)
                .help("Remove Color Range")
                .accessibilityLabel(Text("Remove Color Range"))
                Spacer()
            }
            .buttonStyle(.borderless)
        }
    }

    private func delta(_ adjustment: EditRecipe.ColorAdjustment) -> String {
        let f = { (v: Double) in v.formatted(.number.precision(.fractionLength(0))) }
        return "ΔH \(f(adjustment.hue))  ΔS \(f(adjustment.saturation))  ΔL \(f(adjustment.lightness))"
    }

    // Skin tone: one range, plus uniformity.
    @ViewBuilder
    private var skinTone: some View {
        let skin = Binding<EditRecipe.ColorEditor.SkinTone>(
            get: { (develop.toolRecipe.colorEditor ?? .init()).skinTone ?? .init() },
            set: { value in update { $0.skinTone = value } })
        rangeWheel(skin.range, others: [])
        let gesture = develop.gesture(String(localized: "Skin Tone"))
        EditSlider(label: "Smoothness", value: skin.range.smoothness, range: 0...100, defaultValue: 25, onGesture: gesture)
        sectionLabel("Amount")
        adjustmentSliders(skin.range.adjustment, name: String(localized: "Skin Tone"))
        sectionLabel("Uniformity")
        EditSlider(label: "Hue", value: skin.uniformityHue, range: 0...100, onGesture: gesture)
        EditSlider(label: "Saturation", value: skin.uniformitySaturation, range: 0...100, onGesture: gesture)
        EditSlider(label: "Lightness", value: skin.uniformityLightness, range: 0...100, onGesture: gesture)
    }

    private func sectionLabel(_ title: LocalizedStringKey) -> some View {
        Text(title)
            .font(.caption.weight(.semibold))
            .foregroundStyle(.secondary)
            .frame(maxWidth: .infinity, alignment: .center)
            .padding(.top, 4)
    }

    private func rangeWheel(_ range: Binding<EditRecipe.ColorEditor.Range>,
                            others: [(hue: Double, width: Double)]) -> some View {
        HueRangeEditor(
            hue: range.hue,
            width: range.width,
            smoothness: range.smoothness,
            others: others,
            onGesture: develop.gesture(String(localized: "Color Editor"))
        )
        .frame(maxWidth: 220)
        .frame(maxWidth: .infinity)
    }

    @ViewBuilder
    private func adjustmentSliders(_ adjustment: Binding<EditRecipe.ColorAdjustment>, name: String) -> some View {
        let gesture = develop.gesture(name)
        EditSlider(label: "Hue", value: adjustment.hue, range: -30...30, precision: 1, onGesture: gesture)
        EditSlider(label: "Saturation", value: adjustment.saturation, range: -100...100, onGesture: gesture)
        EditSlider(label: "Lightness", value: adjustment.lightness, range: -100...100, onGesture: gesture)
    }
}

extension EditRecipe.ColorEditor.Band {
    var title: String {
        switch self {
        case .red: String(localized: "Red")
        case .orange: String(localized: "Orange")
        case .yellow: String(localized: "Yellow")
        case .green: String(localized: "Green")
        case .cyan: String(localized: "Cyan")
        case .blue: String(localized: "Blue")
        case .purple: String(localized: "Purple")
        case .magenta: String(localized: "Magenta")
        }
    }
}

extension Array {
    subscript(safe index: Int) -> Element? { indices.contains(index) ? self[index] : nil }
}

// MARK: - Black & white

private struct BlackAndWhiteTool: View {
    @Environment(DevelopModel.self) private var develop
    @AppStorage("blackAndWhiteTab") private var tabRaw = "sensitivity"

    private var mono: Binding<EditRecipe.BlackAndWhite> {
        Binding(
            get: { develop.toolRecipe.blackAndWhite ?? .init() },
            set: { value in develop.editTools { $0.blackAndWhite = value } })
    }

    var body: some View {
        let enabled = develop.toolRecipe.blackAndWhite?.isEnabled ?? false
        ToolSection(title: "Black & White", id: "blackAndWhite", isModified: develop.toolRecipe.normalized.blackAndWhite != nil,
                    onReset: { develop.applyTools(String(localized: "Reset Black & White")) { $0.blackAndWhite = nil } }) {
            Toggle("Enable Black & White", isOn: Binding(
                get: { enabled },
                set: { on in develop.applyTools(on ? String(localized: "Black & White") : String(localized: "Color")) { recipe in
                    var next = recipe.blackAndWhite ?? .init()
                    next.isEnabled = on
                    recipe.blackAndWhite = next
                } }))
            CompactSegments(selection: $tabRaw, options: [("sensitivity", "Color Sensitivity"), ("split", "Split Tone")],
                            groupLabel: "Black & White")

            let gesture = develop.gesture(String(localized: "Black & White"))
            if tabRaw == "split" {
                EditSlider(label: "Highlight Hue", value: mono.highlightHue, range: 0...360, defaultValue: 50,
                           gradient: hueGradient, isEnabled: enabled, onGesture: gesture)
                EditSlider(label: "Saturation", value: mono.highlightSaturation, range: 0...100,
                           isEnabled: enabled, onGesture: gesture)
                EditSlider(label: "Shadow Hue", value: mono.shadowHue, range: 0...360, defaultValue: 230,
                           gradient: hueGradient, isEnabled: enabled, onGesture: gesture)
                EditSlider(label: "Saturation", value: mono.shadowSaturation, range: 0...100,
                           isEnabled: enabled, onGesture: gesture)
            } else {
                filters
                sensitivity("Red", \.red, hue: 29, enabled: enabled, gesture: gesture)
                sensitivity("Yellow", \.yellow, hue: 110, enabled: enabled, gesture: gesture)
                sensitivity("Green", \.green, hue: 142, enabled: enabled, gesture: gesture)
                sensitivity("Cyan", \.cyan, hue: 195, enabled: enabled, gesture: gesture)
                sensitivity("Blue", \.blue, hue: 264, enabled: enabled, gesture: gesture)
                sensitivity("Magenta", \.magenta, hue: 328, enabled: enabled, gesture: gesture)
            }
        }
    }

    /// Colour filters: the glass in front of the lens, as six swatches that
    /// set the sensitivities below (and turn Black & White on).
    private var filters: some View {
        let mix = develop.toolRecipe.blackAndWhite ?? .init()
        return HStack(spacing: 6) {
            Text("Filter").font(.callout).frame(width: EditLabelWidth.width, alignment: .trailing)
            ForEach(ColorFilter.allCases, id: \.self) { filter in
                let selected = filter.matches(mix)
                Button {
                    develop.applyTools(String(localized: "Filter: \(filter.title)")) { recipe in
                        recipe.blackAndWhite = filter.applied(to: recipe.blackAndWhite ?? .init())
                    }
                } label: {
                    Circle()
                        .fill(filter.swatch)
                        .frame(width: 16, height: 16)
                        .overlay(Circle().strokeBorder(selected ? Color.accentColor : Color.primary.opacity(0.25),
                                                       lineWidth: selected ? 2 : 1))
                }
                .buttonStyle(.plain)
                .help(filter.help)
                .accessibilityLabel(Text(filter.title))
                .accessibilityAddTraits(selected ? .isSelected : [])
            }
            Spacer(minLength: 0)
        }
    }

    private func sensitivity(_ label: LocalizedStringResource, _ field: WritableKeyPath<EditRecipe.BlackAndWhite, Double>,
                             hue: Double, enabled: Bool, gesture: @escaping (Bool) -> Void) -> some View {
        EditSlider(label: label, value: mono[dynamicMember: field], range: -100...100,
                   gradient: Gradient(colors: [Color(white: 0.15), OKLCh.color(lightness: 0.7, chroma: 0.15, hue: hue), Color(white: 0.9)]),
                   isEnabled: enabled, onGesture: gesture)
    }
}

extension ColorFilter {
    var title: String {
        switch self {
        case .neutral: String(localized: "No Filter")
        case .red: String(localized: "Red Filter")
        case .orange: String(localized: "Orange Filter")
        case .yellow: String(localized: "Yellow Filter")
        case .green: String(localized: "Green Filter")
        case .blue: String(localized: "Blue Filter")
        }
    }

    /// What the filter is used for, as photographers know them.
    var help: String {
        switch self {
        case .neutral: String(localized: "No filter: every colour at its own brightness")
        case .red: String(localized: "Red filter: dark, dramatic skies; lighter skin and brick")
        case .orange: String(localized: "Orange filter: darker skies, lighter skin, between yellow and red")
        case .yellow: String(localized: "Yellow filter: slightly darker skies, clouds stand out")
        case .green: String(localized: "Green filter: lighter foliage, darker reds")
        case .blue: String(localized: "Blue filter: lighter skies, more haze, darker skin")
        }
    }

    var swatch: Color {
        switch self {
        case .neutral: Color(white: 0.6)
        case .red: OKLCh.color(lightness: 0.6, chroma: 0.2, hue: 29)
        case .orange: OKLCh.color(lightness: 0.72, chroma: 0.17, hue: 60)
        case .yellow: OKLCh.color(lightness: 0.88, chroma: 0.17, hue: 100)
        case .green: OKLCh.color(lightness: 0.7, chroma: 0.18, hue: 142)
        case .blue: OKLCh.color(lightness: 0.55, chroma: 0.18, hue: 264)
        }
    }
}
