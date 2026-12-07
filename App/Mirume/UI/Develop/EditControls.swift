import AppKit
import MirumeCore
import MirumeDevelop
import SwiftUI

/// One of the RAW decoder's switches (`EditRecipe.BaseCharacteristics`), as
/// a toggle. Base Characteristics lists them all as quick settings, and each
/// appears again in the tool it decides for: highlight recovery and the HDR
/// flag with the HDR sliders, the camera profile's lens correction with Lens
/// Correction (the user, 2026-11-05). Every instance binds to the same value.
struct BaseCharacteristicToggle: View {
    @Environment(DevelopModel.self) private var develop
    let title: LocalizedStringKey
    let field: WritableKeyPath<EditRecipe.BaseCharacteristics, Bool>
    var help: LocalizedStringKey? = nil

    init(_ title: LocalizedStringKey, _ field: WritableKeyPath<EditRecipe.BaseCharacteristics, Bool>,
         help: LocalizedStringKey? = nil) {
        self.title = title
        self.field = field
        self.help = help
    }

    var body: some View {
        let toggle = Toggle(title, isOn: Binding(
            get: { (develop.toolRecipe.base ?? .init())[keyPath: field] },
            set: { value in develop.applyTools(String(localized: "Base Characteristics")) { recipe in
                var next = recipe.base ?? .init()
                next[keyPath: field] = value
                recipe.base = next
            } }
        ))
        if let help { toggle.help(help) } else { toggle }
    }
}

/// How a slider's track maps to its value.
enum SliderScale {
    case linear
    /// Even steps in mireds (1e6 / kelvin): colour temperature as the eye
    /// sees it, so 3000 → 3500 K moves as far as 6000 → 8000 K.
    case mired
}

/// The label column every Edit-face control reserves, so labels sit on one
/// shared indent across sections. Sized for German ("Sättigung"); English
/// carries a little slack.
enum EditLabelWidth {
    static let width: CGFloat = 88
}

extension Binding<Double> {
    /// The value with its sign flipped, for a slider whose direction differs
    /// from the recipe's. Zero stays +0: a −0 would show as "-0" and be saved
    /// as −0.0.
    var negated: Binding<Double> {
        Binding(get: { wrappedValue == 0 ? 0 : -wrappedValue },
                set: { wrappedValue = $0 == 0 ? 0 : -$0 })
    }
}

/// Capture One's slider: label, track, editable value, and the conventions a
/// photo editor's sliders share. Double-click the label or the knob to reset;
/// hold ⌥ while dragging for a tenth of the speed; ⌥-scroll over it to nudge.
///
/// A whole drag is one gesture: `onGesture(true)` before the first change and
/// `onGesture(false)` after the last, which is how the develop model makes it
/// one undo step.
struct EditSlider: View {
    /// A resource rather than a key: the History list names a step after
    /// the control moved ("Contrast +12"), so the label must turn into text.
    let label: LocalizedStringResource
    @Binding var value: Double
    let range: ClosedRange<Double>
    var defaultValue: Double = 0
    var scale: SliderScale = .linear
    /// Decimal places shown and typed.
    var precision: Int = 0
    /// Drawn under the track: a temperature or tint ramp, say.
    var gradient: Gradient? = nil
    var isEnabled = true
    /// What the label alone doesn't say, as the label's tooltip.
    var help: LocalizedStringKey? = nil
    let onGesture: (Bool) -> Void

    @State private var dragStart: (value: Double, x: CGFloat)?
    @State private var nudgeTimer: Task<Void, Never>?
    @State private var text = ""
    @FocusState private var editingText: Bool
    /// Told which control a step was, for its History name; absent outside
    /// the develop panel.
    @Environment(DevelopModel.self) private var develop: DevelopModel?

    var body: some View {
        HStack(spacing: 8) {
            Text(label)
                .font(.callout)
                .foregroundStyle(isEnabled ? .primary : .tertiary)
                .lineLimit(1)
                .minimumScaleFactor(0.8)
                .frame(width: EditLabelWidth.width, alignment: .trailing)
                .onTapGesture(count: 2) { if isEnabled { reset() } }
                .help(help ?? "Double-click to reset")
            track
                .frame(height: 18)
            TextField("", text: $text)
                .textFieldStyle(.plain)
                .font(.callout.monospacedDigit())
                .multilineTextAlignment(.trailing)
                .frame(width: 52)
                .padding(.vertical, 2)
                .padding(.horizontal, 4)
                .background(RoundedRectangle(cornerRadius: 4).fill(.quaternary.opacity(0.6)))
                .focused($editingText)
                .onSubmit {
                    commitText()
                    releaseKeyboard()
                }
                .onExitCommand {
                    text = formatted(value)
                    editingText = false
                    releaseKeyboard()
                }
                .disabled(!isEnabled)
                // The field's placeholder is empty; VoiceOver names it
                // after the slider it types into.
                .accessibilityLabel(Text(label))
        }
        .opacity(isEnabled ? 1 : 0.55)
        .onAppear { text = formatted(value) }
        .onDisappear { flushNudge() }
        .onChange(of: value) { _, new in if !editingText { text = formatted(new) } }
        .onChange(of: editingText) { _, editing in if !editing { commitText() } }
        .onChange(of: isEnabled) { _, enabled in if !enabled { flushNudge() } }
    }

    private var track: some View {
        GeometryReader { proxy in
            let width = proxy.size.width
            let position = CGFloat(toUnit(value)) * width
            ZStack(alignment: .leading) {
                Capsule()
                    .fill(gradient.map { AnyShapeStyle(LinearGradient(gradient: $0, startPoint: .leading, endPoint: .trailing)) }
                          ?? AnyShapeStyle(.quaternary))
                    .frame(height: gradient == nil ? 3 : 4)
                // The default's position, so "where zero is" is visible.
                Rectangle()
                    .fill(.secondary.opacity(0.5))
                    .frame(width: 1, height: 7)
                    .offset(x: CGFloat(toUnit(defaultValue)) * width - 0.5)
                RoundedRectangle(cornerRadius: 3)
                    .fill(.white)
                    .shadow(color: .black.opacity(0.35), radius: 1, y: 0.5)
                    .frame(width: 12, height: 14)
                    .offset(x: min(max(position - 6, -6), width - 6))
            }
            .frame(maxHeight: .infinity)
            .contentShape(Rectangle())
            .gesture(drag(width: width))
            .onTapGesture(count: 2) { reset() }
            .overlay(ScrollNudge(isEnabled: isEnabled) { delta in nudge(delta) })
        }
        .allowsHitTesting(isEnabled)
        .help("Double-click to reset; hold ⌥ for fine control or ⌥-scroll to nudge")
        // A custom track is invisible to VoiceOver unless it says what it
        // is: a labelled, adjustable value. A step is 1% of the *track*, so
        // a mired slider steps evenly the way its drag moves, and each step
        // is bracketed like a drag — one undo step per adjust.
        .accessibilityElement()
        .accessibilityLabel(Text(label))
        .accessibilityValue(Text(formatted(value)))
        .accessibilityAdjustableAction { direction in
            flushNudge()
            let step = 0.01
            let unit = toUnit(value)
            onGesture(true)
            switch direction {
            case .increment: value = min(max(fromUnit(min(unit + step, 1)), range.lowerBound), range.upperBound)
            case .decrement: value = min(max(fromUnit(max(unit - step, 0)), range.lowerBound), range.upperBound)
            @unknown default: break
            }
            endStep()
        }
    }

    private func drag(width: CGFloat) -> some Gesture {
        DragGesture(minimumDistance: 0)
            .onChanged { gesture in
                if dragStart == nil {
                    flushNudge()
                    onGesture(true)
                    // A press on the track jumps there; a drag then moves from it.
                    let unit = Double(min(max(gesture.startLocation.x / max(width, 1), 0), 1))
                    let start = fromUnit(unit)
                    dragStart = (start, gesture.startLocation.x)
                    value = start
                }
                guard let dragStart else { return }
                let fine = NSEvent.modifierFlags.contains(.option) ? 0.1 : 1
                let delta = Double((gesture.location.x - dragStart.x) / max(width, 1)) * fine
                value = fromUnit(min(max(toUnit(dragStart.value) + delta, 0), 1))
            }
            .onEnded { _ in
                dragStart = nil
                endStep()
            }
    }

    /// Consecutive wheel notches coalesce into one undo step, ending once the
    /// wheel has been still for 400 ms (or when the slider leaves the screen).
    private func nudge(_ delta: CGFloat) {
        if nudgeTimer == nil {
            onGesture(true)
        }
        nudgeTimer?.cancel()
        let step = (range.upperBound - range.lowerBound) / 200
        value = min(max(value + Double(delta) * step, range.lowerBound), range.upperBound)
        nudgeTimer = Task {
            try? await Task.sleep(for: .milliseconds(400))
            guard !Task.isCancelled else { return }
            nudgeTimer = nil
            endStep()
        }
    }

    private func flushNudge() {
        guard let timer = nudgeTimer else { return }
        timer.cancel()
        nudgeTimer = nil
        endStep()
    }

    private func reset() {
        flushNudge()
        onGesture(true)
        value = defaultValue
        endStep()
    }

    /// Return and `Esc` finish with the field. Dropping SwiftUI's focus can
    /// leave AppKit's field editor holding the keyboard, and every bare key
    /// then goes on being typed into it.
    private func releaseKeyboard() {
        guard let window = NSApp.keyWindow,
              let activeText = window.firstResponder as? NSText
        else { return }
        Task { @MainActor [weak window, weak activeText] in
            try? await Task.sleep(for: .milliseconds(50))
            guard !editingText, let window, let activeText,
                  window.firstResponder === activeText
            else { return }
            window.makeFirstResponder(nil)
        }
    }

    private func commitText() {
        defer { editingText = false }
        // Leaving the field as it was found is not an edit, and not an undo step.
        guard text != formatted(value) else { return }
        guard let typed = SliderText.value(text) else { text = formatted(value); return }
        flushNudge()
        onGesture(true)
        value = min(max(typed, range.lowerBound), range.upperBound)
        endStep()
        text = formatted(value)
    }

    /// Ends the step, named for this control and where it ended up:
    /// "Contrast +12", a sign wherever the range has one.
    private func endStep() {
        let shown = formatted(value)
        let signed = range.lowerBound < 0 && value > 0 && shown != formatted(0) ? "+" + shown : shown
        develop?.nameStep(control: String(localized: label), value: signed)
        onGesture(false)
    }

    private func formatted(_ value: Double) -> String {
        value.formatted(.number.precision(.fractionLength(precision)))
    }

    private func toUnit(_ value: Double) -> Double {
        switch scale {
        case .linear:
            return (value - range.lowerBound) / (range.upperBound - range.lowerBound)
        case .mired:
            let lo = 1e6 / range.upperBound, hi = 1e6 / range.lowerBound
            return 1 - (1e6 / max(value, 1) - lo) / (hi - lo)
        }
    }

    private func fromUnit(_ unit: Double) -> Double {
        switch scale {
        case .linear:
            return range.lowerBound + unit * (range.upperBound - range.lowerBound)
        case .mired:
            let lo = 1e6 / range.upperBound, hi = 1e6 / range.lowerBound
            return (1e6 / (hi - unit * (hi - lo))).rounded()
        }
    }
}

/// Routes ⌥-scroll wheel events to whichever slider track sits under the
/// pointer, using a single shared AppKit event monitor instead of one per slider.
@MainActor
private final class ScrollNudgeRouter {
    static let shared = ScrollNudgeRouter()

    private struct Entry {
        weak var view: ScrollNudge.NudgeView?
    }

    private var entries: [ObjectIdentifier: Entry] = [:]
    private var monitor: Any?

    func register(_ view: ScrollNudge.NudgeView) {
        entries[ObjectIdentifier(view)] = Entry(view: view)
        if monitor == nil {
            monitor = NSEvent.addLocalMonitorForEvents(matching: .scrollWheel) { [weak self] event in
                self?.handle(event) ?? event
            }
        }
    }

    func unregister(_ view: ScrollNudge.NudgeView) {
        entries.removeValue(forKey: ObjectIdentifier(view))
        pruneAndUpdateMonitor()
    }

    private func pruneAndUpdateMonitor() {
        entries = entries.filter { $0.value.view != nil }
        if entries.isEmpty, let monitor {
            NSEvent.removeMonitor(monitor)
            self.monitor = nil
        }
    }

    private func handle(_ event: NSEvent) -> NSEvent? {
        guard event.modifierFlags.contains(.option),
              !event.hasPreciseScrollingDeltas,
              event.scrollingDeltaY != 0,
              let eventWindow = event.window
        else { return event }

        var needsPrune = false
        for entry in entries.values {
            guard let view = entry.view else {
                needsPrune = true
                continue
            }
            guard view.window === eventWindow,
                  view.isEnabled,
                  !view.isHiddenOrHasHiddenAncestor,
                  view.visibleRect.contains(view.convert(event.locationInWindow, from: nil))
            else { continue }
            view.onNudge?(event.scrollingDeltaY > 0 ? 1 : -1)
            if needsPrune { pruneAndUpdateMonitor() }
            return nil
        }
        if needsPrune { pruneAndUpdateMonitor() }
        return event
    }
}

/// ⌥-scroll wheel nudging over a slider, without stealing plain scrolling
/// from the Edit panel.
private struct ScrollNudge: NSViewRepresentable {
    let isEnabled: Bool
    let onNudge: (CGFloat) -> Void

    func makeNSView(context: Context) -> NudgeView {
        let view = NudgeView()
        view.isEnabled = isEnabled
        view.onNudge = onNudge
        return view
    }

    func updateNSView(_ view: NudgeView, context: Context) {
        view.isEnabled = isEnabled
        view.onNudge = onNudge
    }

    static func dismantleNSView(_ view: NudgeView, coordinator: ()) {
        ScrollNudgeRouter.shared.unregister(view)
    }

    final class NudgeView: NSView {
        var isEnabled = true
        var onNudge: ((CGFloat) -> Void)?
        /// Clicks go to the SwiftUI track underneath.
        override func hitTest(_ point: NSPoint) -> NSView? { nil }

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            if window != nil {
                ScrollNudgeRouter.shared.register(self)
            } else {
                ScrollNudgeRouter.shared.unregister(self)
            }
        }
    }
}

/// One of Capture One's tools: a collapsible section with a title, a reset
/// that only shows when something is changed, and its controls.
///
/// An Advanced tool (`AdvancedTools`) can be taken out of the layout (its −
/// while the layouts are being edited); taken out, it draws nothing unless
/// it is in use (`isModified`), and then says so, with Keep in Advanced.
struct ToolSection<Content: View>: View {
    let title: LocalizedStringKey
    /// Persisted fold state, by a stable key.
    let id: String
    var isModified = false
    var onReset: (() -> Void)? = nil
    @ViewBuilder let content: () -> Content

    @AppStorage(AppSettings.Key.collapsedEditTools) private var collapsedRaw = ""
    /// The layouts; absent outside the develop panel.
    @Environment(DevelopModel.self) private var develop: DevelopModel?

    private var isCollapsed: Bool { ToolFold.isCollapsed(id, in: collapsedRaw) }

    var body: some View {
        let isTool = AdvancedTools.tab(of: id) != nil
        let removed = isTool && develop?.advancedRemovedTools.contains(id) == true
        if AdvancedTools.isShown(id, removed: develop?.advancedRemovedTools ?? [], isInUse: isModified) {
            section(isTool: isTool, revealed: removed)
        }
    }

    private func section(isTool: Bool, revealed: Bool) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            PanelSectionHeader(
                title: Text(title),
                isExpanded: !isCollapsed,
                isModified: isModified,
                onToggle: { withMotion(.snappy(duration: 0.18)) { collapsedRaw = ToolFold.toggling(id, in: collapsedRaw) } },
                trailing: {
                    if isModified, let onReset {
                        Button(action: onReset) {
                            Image(systemName: "arrow.uturn.backward")
                        }
                        .buttonStyle(.borderless)
                        .help("Reset")
                        .accessibilityLabel(Text("Reset"))
                        .accessibilityHint(Text(title))
                    }
                    if isTool, !revealed, develop?.isCustomizingControls == true {
                        Button { develop?.removeFromAdvanced(id) } label: {
                            Image(systemName: "minus.circle.fill")
                                .foregroundStyle(.red)
                                .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .help("Remove from Advanced")
                        .accessibilityLabel(Text("Remove from Advanced"))
                        .accessibilityHint(Text(title))
                    }
                }
            )
            if revealed { AdvancedRevealedNote(tool: id) }
            if !isCollapsed {
                content()
            }
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 10)
        // Easy's Show scrolls Advanced to a section by this id.
        .id(id)
    }

}

/// Which of the panel's tools are folded: the ids in one stored string, so a new
/// tool needs no setting of its own.
enum ToolFold {
    static func isCollapsed(_ id: String, in raw: String) -> Bool {
        raw.split(separator: ",").contains(Substring(id))
    }

    static func toggling(_ id: String, in raw: String) -> String {
        var ids = Set(raw.split(separator: ",").map(String.init))
        if ids.contains(id) { ids.remove(id) } else { ids.insert(id) }
        return ids.sorted().joined(separator: ",")
    }

    /// The list with `id` unfolded, whatever it was.
    static func expanding(_ id: String, in raw: String) -> String {
        isCollapsed(id, in: raw) ? toggling(id, in: raw) : raw
    }
}

/// A segmented control that always fits the width it is offered.
///
/// AppKit's segmented control will not go narrower than its labels, and
/// German labels ("Farbempfindlichkeit") made it wider than the inspector:
/// the whole tab then grew past the panel and was cut off at both sides.
/// Here every segment takes an equal share and its label shrinks, then
/// truncates (the full name is the tooltip).
struct CompactSegments<Value: Hashable>: View {
    @Binding var selection: Value
    let options: [(value: Value, title: LocalizedStringKey)]
    /// What VoiceOver calls the segments as a group ("Channel"); nil leaves
    /// them a plain row inside their tool's section.
    var groupLabel: LocalizedStringKey? = nil

    var body: some View {
        HStack(spacing: 2) {
            ForEach(options.indices, id: \.self) { index in
                let option = options[index]
                let isSelected = option.value == selection
                Button {
                    selection = option.value
                } label: {
                    Text(option.title)
                        .font(.callout)
                        .lineLimit(1)
                        .minimumScaleFactor(0.7)
                        .truncationMode(.tail)
                        .padding(.horizontal, 4)
                        .frame(maxWidth: .infinity, minHeight: 22)
                        .panelValue(isSelected)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help(option.title)
                .accessibilityAddTraits(isSelected ? .isSelected : [])
            }
        }
        .padding(2)
        .background(.quaternary.opacity(0.6), in: Capsule())
        .frame(maxWidth: .infinity)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(groupLabel.map { Text($0) } ?? Text(verbatim: ""))
    }
}
