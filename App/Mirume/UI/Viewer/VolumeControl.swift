import AppKit
import SwiftUI

/// Mute, and the level behind it.
///
/// One control, not two: a speaker icon that only mutes leaves the level
/// somewhere else entirely — usually a menu. So the icon mutes and the level
/// sits beside it, in the same pill rather than as a popover over the picture.
///
/// The track is always there, at a fixed width. It used to unroll out of the
/// icon when the pointer arrived — the hover-expanded chrome the 2026-10-14
/// review rejected — and the transport row has the width to hold it open:
/// over the picture the row stays under the narrowest picture column (the
/// window's 880-pt minimum less the widest pinned strip), and the panel's
/// row was already budgeted for its open state (`Scrubber.flexes`).
struct VolumeControl: View {
    let isMuted: Bool
    @Binding var volume: Double
    let toggleMute: () -> Void
    /// Every interaction hands the keyboard back, like everything else in this
    /// pill — the viewer's key map is the one thing it cannot afford to lose.
    let refocus: () -> Void

    /// The pointer is on the track: the knob shows, as on the scrubber.
    /// Nothing moves or appears around it — the track itself is permanent.
    @State private var isHovering = false
    @State private var isDragging = false
    /// The real `NSView` behind the control, purely so the wheel monitor can
    /// ask whether the pointer is over it. See `installWheel`.
    @State private var probe = ProbeBox()
    @State private var wheelMonitor: Any?

    /// The level track's width. Over the picture it is room to aim; in the
    /// panel pill a narrower one is what lets the whole transport row fit —
    /// 64 there pushed the panel's pill past 300.
    var trackWidth: CGFloat = 64

    /// The knob is up while the hand is on the track.
    private var isActive: Bool { isHovering || isDragging }

    var body: some View {
        HStack(spacing: 6) {
            Button {
                toggleMute()
                refocus()
            } label: {
                Image(systemName: icon)
                    .font(.system(size: 12))
                    // Fixed, because the four speaker glyphs are different
                    // widths and the slider beside them would shift as the
                    // level crossed each threshold.
                    .frame(width: 16, height: 16)
                    .contentTransition(.symbolEffect(.replace))
                    // Drawn 16, hit 24×24: the larger frame takes the click,
                    // and the negative padding hands the row back the 16 it
                    // laid out before, so nothing beside the icon moves.
                    .frame(width: TransportControls.hitSize, height: TransportControls.hitSize)
                    .contentShape(.rect)
                    .padding(-(TransportControls.hitSize - 16) / 2)
            }
            .buttonStyle(.plain)
            .foregroundStyle(isMuted ? AnyShapeStyle(.tint) : AnyShapeStyle(.secondary))
            .help(isMuted ? String(localized: "Unmute — M") : String(localized: "Mute — M"))
            // The action, not the tooltip's wording: the help carries the key
            // ("Mute — M"), which is not what a screen reader should say.
            .accessibilityLabel(isMuted ? Text("Unmute") : Text("Mute"))

            track
                .frame(width: trackWidth)
                .onHover { isHovering = $0 }
        }
        .background {
            Probe(box: probe) { delta in
                set(volume + delta)
            }
        }
        .onAppear { installWheel() }
        .onDisappear {
            if let wheelMonitor { NSEvent.removeMonitor(wheelMonitor) }
            wheelMonitor = nil
        }
    }

    /// Drawn, not `Slider`. A `Slider` takes keyboard focus the moment it is
    /// clicked, and the viewer's arrows have to keep meaning "previous / next
    /// frame" — the same reason the scrubber beside it is hand-built.
    private var track: some View {
        GeometryReader { proxy in
            let width = proxy.size.width
            let filled = max(0, min(width, width * volume))
            ZStack(alignment: .leading) {
                Capsule().fill(.primary.opacity(0.18))
                Capsule()
                    .fill(isMuted ? AnyShapeStyle(.tertiary) : AnyShapeStyle(.primary.opacity(0.85)))
                    .frame(width: filled)
                // The knob the scrubber beside it has: white, 10 points, under
                // the hand only, so it is not parked in front of everyone.
                Circle()
                    .fill(.white)
                    .shadow(color: .black.opacity(0.3), radius: 2, y: 1)
                    .frame(width: isActive ? 10 : 0, height: isActive ? 10 : 0)
                    .offset(x: filled - (isActive ? 5 : 0))
            }
            .frame(height: isActive ? 5 : 3)
            .frame(maxHeight: .infinity)
            // The knob growing is a scale: instant under Reduce Motion.
            .motionAnimation(.easeOut(duration: ChromeTiming.quickFade), value: isActive)
            // The strip is the target, not the four-point line.
            .contentShape(Rectangle())
            .gesture(
                DragGesture(minimumDistance: 0)
                    .onChanged { value in
                        isDragging = true
                        set(Double(value.location.x / max(width, 1)))
                    }
                    .onEnded { _ in
                        isDragging = false
                        refocus()
                    }
            )
        }
        .frame(height: 16)
        // Drawn, so VoiceOver has to be told: the level as one adjustable,
        // in percent the reader's language writes ("50 %" in German), with
        // the mute said beside it — the track keeps its level while muted.
        // A step is a tenth, about what one wheel detent moves it.
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text("Volume"))
        .accessibilityValue(Text(verbatim: spokenLevel))
        .accessibilityAdjustableAction { direction in
            switch direction {
            case .increment: set(volume + 0.1)
            case .decrement: set(volume - 0.1)
            @unknown default: break
            }
        }
    }

    private var spokenLevel: String {
        let level = volume.formatted(.percent.precision(.fractionLength(0)))
        return isMuted ? String(localized: "\(level), muted") : level
    }

    private var icon: String {
        guard !isMuted else { return "speaker.slash.fill" }
        switch volume {
        case ..<0.01: return "speaker.fill"
        case ..<0.34: return "speaker.wave.1.fill"
        case ..<0.67: return "speaker.wave.2.fill"
        default: return "speaker.wave.3.fill"
        }
    }

    /// Setting a level is also asking to hear it. Leaving the clip muted while
    /// the slider says 70% would be the control lying about itself.
    private func set(_ value: Double) {
        volume = min(max(value, 0), 1)
        if isMuted, volume > 0 { toggleMute() }
    }

    /// The wheel over the control changes the level.
    ///
    /// A local monitor for the same reason the filmstrip needs one: SwiftUI
    /// owns every view here, there is nothing of ours in the responder chain to
    /// override, and a background `NSView` is a sibling rather than an ancestor
    /// so events over the button never reach it. The probe is only ever asked
    /// where it is, never asked to handle anything.
    private func installWheel() {
        guard wheelMonitor == nil else { return }
        wheelMonitor = NSEvent.addLocalMonitorForEvents(matching: .scrollWheel) { [probe] event in
            let handled = MainActor.assumeIsolated {
                guard let view = probe.view,
                      view.window === event.window,
                      !view.isHiddenOrHasHiddenAncestor
                else { return false }
                guard view.bounds.contains(view.convert(event.locationInWindow, from: nil)) else {
                    return false
                }
                let delta = event.hasPreciseScrollingDeltas
                    ? event.scrollingDeltaY / 220
                    : CGFloat(event.deltaY) / 12
                guard delta != 0 else { return false }
                probe.onWheelDelta?(Double(delta))
                return true
            }
            return handled ? nil : event
        }
    }
}

/// A real view in the hierarchy, so the wheel monitor has something to measure
/// against. It draws nothing and handles nothing.
private struct Probe: NSViewRepresentable {
    let box: ProbeBox
    let onWheelDelta: (Double) -> Void

    func makeNSView(context: Context) -> NSView {
        let view = NSView(frame: .zero)
        box.view = view
        box.onWheelDelta = onWheelDelta
        return view
    }

    func updateNSView(_ view: NSView, context: Context) {
        box.view = view
        box.onWheelDelta = onWheelDelta
    }
}

@MainActor
final class ProbeBox {
    weak var view: NSView?
    var onWheelDelta: ((Double) -> Void)?
}
