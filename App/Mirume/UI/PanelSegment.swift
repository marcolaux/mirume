import SwiftUI

/// The panel's three semantics, one definition each (audit item 2).
///
/// *Navigation* — ModePill, the edit-face tab bar, the mask tool row — marks
/// where you are: the glyph goes primary while its segment sits on a
/// quaternary capsule, and stays secondary when it does not. Segment height
/// 26, the capsule shape (ModePill slides the same capsule between segments
/// with `matchedGeometryEffect`, so it keeps its own drawing and defines the
/// look the others follow).
///
/// *Value choice* — CompactSegments and the status strip's SegmentedChoice —
/// shows what you picked: the chosen value goes white on a tint capsule,
/// height 22 in the panel. SegmentedChoice already draws exactly this.
///
/// *Toggle* — one thing off or on (the histogram's corner toggles, show-mask,
/// edit-on-picture), icon alone: the glyph stays secondary when off and goes
/// white on a tint capsule when on.
extension View {
    /// A navigation segment's dressing, at the tab bar's and the mask row's height.
    func panelNavigation(_ isSelected: Bool) -> some View {
        foregroundStyle(isSelected ? AnyShapeStyle(.primary) : AnyShapeStyle(.secondary))
            .background { if isSelected { Capsule().fill(.quaternary) } }
    }

    /// A value segment's dressing: the chosen value stands out of its container.
    func panelValue(_ isSelected: Bool) -> some View {
        foregroundStyle(isSelected ? AnyShapeStyle(.white) : AnyShapeStyle(.primary))
            .background { if isSelected { Capsule().fill(.tint) } }
    }

    /// An on/off button's dressing, at one size everywhere: a 22 × 22 hit
    /// area holding a `.caption`-sized glyph.
    func panelToggle(_ isOn: Bool) -> some View {
        foregroundStyle(isOn ? AnyShapeStyle(.white) : AnyShapeStyle(.secondary))
            .frame(width: 22, height: 22)
            .background { if isOn { Capsule().fill(.tint) } }
            .contentShape(Rectangle())
    }
}
