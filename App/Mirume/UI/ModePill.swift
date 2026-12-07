import SwiftUI

/// A glass capsule of icon segments, one per mode: the inspector's
/// Info/Edit switch. (It once also switched the sidebar's two faces; the
/// sidebar is one face now, and this is what was left standing — and it
/// once hosted the panel's status strip and transport; they are the
/// panel's header row and their own pill now, and this is the capsule it
/// always was.)
struct ModePill<Mode: Hashable & CaseIterable>: View
where Mode.AllCases: RandomAccessCollection {
    @Binding var selection: Mode
    var title: (Mode) -> String
    var systemImage: (Mode) -> String
    /// The tooltip, when the title alone does not say enough; the title otherwise.
    var help: ((Mode) -> String)?

    init(
        selection: Binding<Mode>,
        title: @escaping (Mode) -> String,
        systemImage: @escaping (Mode) -> String,
        help: ((Mode) -> String)? = nil
    ) {
        self._selection = selection
        self.title = title
        self.systemImage = systemImage
        self.help = help
    }

    @Namespace private var namespace

    var body: some View {
        HStack(spacing: 2) {
            ForEach(Array(Mode.allCases), id: \.self) { mode in
                segment(mode)
            }
        }
        .padding(3)
        .glassEffect(.regular.interactive(), in: .capsule)
    }

    private func segment(_ mode: Mode) -> some View {
        let isSelected = selection == mode
        return Button {
            withAnimation(.snappy(duration: ChromeTiming.panelSlide)) { selection = mode }
        } label: {
            Image(systemName: systemImage(mode))
                .font(.system(size: 13, weight: .medium))
                .frame(width: 36, height: 26)
                .foregroundStyle(isSelected ? AnyShapeStyle(.primary) : AnyShapeStyle(.secondary))
                .background {
                    if isSelected {
                        Capsule()
                            .fill(.quaternary)
                            .matchedGeometryEffect(id: "selection", in: namespace)
                    }
                }
                .contentShape(.capsule)
        }
        .buttonStyle(.plain)
        .help(help?(mode) ?? title(mode))
        .accessibilityLabel(title(mode))
        .accessibilityAddTraits(isSelected ? .isSelected : [])
    }
}