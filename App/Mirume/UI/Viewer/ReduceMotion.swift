import AppKit
import SwiftUI

/// Reduce Motion, decided in one place.
///
/// The rule (System Settings ▸ Accessibility ▸ Display ▸ Reduce Motion): with
/// it on, anything that moves, scales or slides — a panel sliding in, a knob
/// growing, a list scrolling itself, the zoom easing to 100% — becomes an
/// instant change, or a short cross-fade where the caller names one. A plain
/// opacity fade is not motion and stays as it is, so those call sites keep
/// SwiftUI's own `withAnimation` / `.animation` / `.transition(.opacity)`.
///
/// `RatingPill` was the one view that honoured the setting, with its own
/// branch; these generalise that branch so the other call sites need no
/// conditional of their own:
///
/// - `withMotion(_:reduced:_:)` for `withAnimation` in actions and handlers,
/// - `.motionAnimation(_:reduced:value:)` for `.animation(_:value:)`,
/// - `.motionTransition(_:reduced:)` for `.transition(_:)`,
/// - `Motion.isReduced` for AppKit code (display links, layer actions).
enum Motion {
    /// The system's answer, read live. AppKit's own property, so code with no
    /// SwiftUI environment — a display link, an event handler — reads the
    /// same setting `\.accessibilityReduceMotion` reflects.
    static var isReduced: Bool {
        NSWorkspace.shared.accessibilityDisplayShouldReduceMotion
    }

    /// `animation`, or — with Reduce Motion on — `reduced`: nil (an instant
    /// change) unless the caller names a fade.
    static func animation(_ animation: Animation?, reduced: Animation? = nil) -> Animation? {
        isReduced ? reduced : animation
    }
}

/// `withAnimation` under the Reduce Motion rule: `animation` normally, and
/// with the setting on, `reduced` — nil, an instant change, unless the caller
/// names a short fade.
@discardableResult
func withMotion<Result>(
    _ animation: Animation?,
    reduced: Animation? = nil,
    _ body: () throws -> Result
) rethrows -> Result {
    try withAnimation(Motion.animation(animation, reduced: reduced), body)
}

extension View {
    /// `.animation(_:value:)` under the Reduce Motion rule: with the setting
    /// on, `reduced` — nil, an instant change, unless the caller names a fade.
    func motionAnimation<V: Equatable>(
        _ animation: Animation?,
        reduced: Animation? = nil,
        value: V
    ) -> some View {
        modifier(MotionAnimation(animation: animation, reduced: reduced, value: value))
    }

    /// `.transition(_:)` under the Reduce Motion rule: a slide or a scale
    /// becomes `reduced` — a plain fade by default — with the setting on.
    func motionTransition(
        _ transition: AnyTransition,
        reduced: AnyTransition = .opacity
    ) -> some View {
        modifier(MotionTransition(transition: transition, reduced: reduced))
    }
}

private struct MotionAnimation<V: Equatable>: ViewModifier {
    let animation: Animation?
    let reduced: Animation?
    let value: V
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content.animation(reduceMotion ? reduced : animation, value: value)
    }
}

private struct MotionTransition: ViewModifier {
    let transition: AnyTransition
    let reduced: AnyTransition
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func body(content: Content) -> some View {
        content.transition(reduceMotion ? reduced : transition)
    }
}
