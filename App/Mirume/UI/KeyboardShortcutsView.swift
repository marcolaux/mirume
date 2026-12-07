import SwiftUI

/// Help ▸ Keyboard Shortcuts (`⌘/`), and `?` in the viewer.
///
/// A single-instance reference window grouping the app's bindings by surface
/// so photographers can discover single-key culling, video shuttle and develop
/// shortcuts without hunting through menus.
struct KeyboardShortcutsView: View {
    static let windowID = "shortcuts"

    @Environment(\.dismiss) private var dismiss

    var body: some View {
        ScrollView {
            HStack(alignment: .top, spacing: 16) {
                VStack(alignment: .leading, spacing: 16) {
                    ShortcutSectionCard(section: Self.navigationAndGrid)
                    ShortcutSectionCard(section: Self.viewerAndCulling)
                }
                .frame(maxWidth: .infinity, alignment: .topLeading)

                VStack(alignment: .leading, spacing: 16) {
                    ShortcutSectionCard(section: Self.editingAndMasks)
                    ShortcutSectionCard(section: Self.video)
                    ShortcutSectionCard(section: Self.tabsAndSplits)
                }
                .frame(maxWidth: .infinity, alignment: .topLeading)
            }
            .padding(20)
        }
        .scrollBounceBehavior(.basedOnSize)
        .frame(minWidth: 640, idealWidth: 740, minHeight: 420, idealHeight: 560)
        .onExitCommand { dismiss() }
    }

    // MARK: - Shortcut catalog

    private static let navigationAndGrid = ShortcutSection(
        title: String(localized: "Navigation & Grid"),
        systemImage: "square.grid.2x2",
        items: [
            ShortcutItem(keys: ["Space", "Return"], separator: "/", action: String(localized: "Open in Viewer")),
            ShortcutItem(keys: ["I", "⌘I"], separator: "/", action: String(localized: "Toggle Inspector")),
            ShortcutItem(keys: ["E"], action: String(localized: "Toggle Edit")),
            ShortcutItem(keys: ["F"], action: String(localized: "Full Screen")),
            ShortcutItem(keys: ["⌘F"], action: String(localized: "Search by Filename")),
            ShortcutItem(keys: ["⌘N"], action: String(localized: "New Window")),
            ShortcutItem(keys: ["⇧⌘N"], action: String(localized: "New Project")),
            ShortcutItem(keys: ["T"], action: String(localized: "Write Note")),
            ShortcutItem(keys: ["\\"], action: String(localized: "Before/After on Selected Edited Tiles")),
            ShortcutItem(keys: ["⌫"], action: String(localized: "Move to Bin")),
            ShortcutItem(keys: ["⌘⌫"], action: String(localized: "Remove from Library")),
        ]
    )

    private static let viewerAndCulling = ShortcutSection(
        title: String(localized: "Viewer & Culling"),
        systemImage: "photo",
        items: [
            ShortcutItem(keys: ["←", "→", "Space"], separator: "/", action: String(localized: "Previous / Next Photo")),
            ShortcutItem(keys: ["⌥↑", "⌥↓"], separator: "/", action: String(localized: "Previous / Next Day")),
            ShortcutItem(keys: ["1–5"], action: String(localized: "Rate")),
            ShortcutItem(keys: ["0", "U"], separator: "/", action: String(localized: "Unrate")),
            ShortcutItem(keys: ["X"], action: String(localized: "Reject")),
            ShortcutItem(keys: ["↑"], action: String(localized: "Raise Rating")),
            ShortcutItem(keys: ["↓"], action: String(localized: "Switch RAW/JPG or LOG/709")),
            ShortcutItem(keys: ["Z"], action: String(localized: "Zoom Fit ↔ 100%")),
            ShortcutItem(keys: ["Esc"], action: String(localized: "Close Viewer")),
            ShortcutItem(keys: ["⌘'"], action: String(localized: "Create Virtual Copy")),
        ]
    )

    private static let video = ShortcutSection(
        title: String(localized: "Video"),
        systemImage: "film",
        items: [
            ShortcutItem(keys: ["Space"], action: String(localized: "Play / Pause")),
            ShortcutItem(keys: ["J", "K", "L"], separator: "/", action: String(localized: "Shuttle Reverse / Pause / Forward")),
            ShortcutItem(keys: [",", ".", "⌘←", "⌘→"], separator: "/", action: String(localized: "Skip Back / Forward")),
            ShortcutItem(keys: ["<", ">"], separator: "/", action: String(localized: "Step 1 Frame")),
            ShortcutItem(keys: ["M"], action: String(localized: "Mute")),
        ]
    )

    private static let tabsAndSplits = ShortcutSection(
        title: String(localized: "Tabs & Splits"),
        systemImage: "rectangle.split.2x1",
        items: [
            ShortcutItem(keys: ["⌘T"], action: String(localized: "New Tab")),
            ShortcutItem(keys: ["⇧⌘T"], action: String(localized: "Reopen Closed Tab")),
            ShortcutItem(keys: ["⌘W"], action: String(localized: "Close Tab")),
            ShortcutItem(keys: ["⇧⌘W"], action: String(localized: "Close Window")),
            ShortcutItem(keys: ["⌃Tab", "⌃⇧Tab"], separator: "/", action: String(localized: "Next / Previous Tab")),
            ShortcutItem(keys: ["⌘1–9"], action: String(localized: "Select Tab")),
            ShortcutItem(keys: ["⇧F"], action: String(localized: "Full-Window Focus")),
            ShortcutItem(keys: ["⌘\\"], action: String(localized: "Split Right")),
            ShortcutItem(keys: ["⇧⌘\\"], action: String(localized: "Split Down")),
            ShortcutItem(keys: ["⌥⌘←", "⌥⌘→", "⌥⌘↑", "⌥⌘↓"], separator: "/", action: String(localized: "Focus Adjacent Pane")),
        ]
    )

    private static let editingAndMasks = ShortcutSection(
        title: String(localized: "Editing & Masks"),
        systemImage: "slider.horizontal.3",
        items: [
            ShortcutItem(keys: ["\\"], action: String(localized: "Before/After")),
            ShortcutItem(keys: ["Y", "⌘Y"], separator: "/", action: String(localized: "Cycle Split / Wipe Compare")),
            ShortcutItem(keys: ["C"], action: String(localized: "Crop")),
            ShortcutItem(keys: ["W"], action: String(localized: "Exposure Warning")),
            ShortcutItem(keys: ["P"], action: String(localized: "Focus Peaking")),
            ShortcutItem(keys: ["M"], action: String(localized: "Show Mask (when layer active)")),
            ShortcutItem(keys: ["[", "]"], separator: "/", action: String(localized: "Brush Size")),
            ShortcutItem(keys: ["⌥-drag"], action: String(localized: "Fine Slider Adjust")),
            ShortcutItem(keys: ["⌥-scroll"], action: String(localized: "Nudge Slider")),
            ShortcutItem(keys: [String(localized: "Double-click")], action: String(localized: "Reset Slider")),
            ShortcutItem(keys: ["⇧⌘C", "⇧⌘V", "⌥⇧⌘V"], separator: "/", action: String(localized: "Copy / Paste / Selective Paste")),
            ShortcutItem(keys: ["⌘E"], action: String(localized: "Export")),
        ]
    )
}

// MARK: - Pieces

private struct ShortcutSection: Identifiable {
    let title: String
    let systemImage: String
    let items: [ShortcutItem]

    var id: String { title }
}

private struct ShortcutItem: Identifiable {
    let keys: [String]
    var separator: String = " "
    let action: String

    var id: String { "\(keys.joined(separator: ","))-\(action)" }
}

private struct ShortcutSectionCard: View {
    let section: ShortcutSection

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Label(section.title, systemImage: section.systemImage)
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(.secondary)

            VStack(spacing: 0) {
                ForEach(Array(section.items.enumerated()), id: \.element.id) { index, item in
                    if index > 0 {
                        Divider()
                            .opacity(0.5)
                    }
                    ShortcutRow(item: item)
                }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 4)
            .background(.quaternary.opacity(0.35), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
        }
    }
}

private struct ShortcutRow: View {
    let item: ShortcutItem

    var body: some View {
        HStack(alignment: .center, spacing: 10) {
            Text(item.action)
                .font(.callout)
                .foregroundStyle(.primary)
                .fixedSize(horizontal: false, vertical: true)

            Spacer(minLength: 8)

            HStack(spacing: 3) {
                ForEach(Array(item.keys.enumerated()), id: \.offset) { index, key in
                    if index > 0 {
                        Text(verbatim: item.separator)
                            .font(.caption2)
                            .foregroundStyle(.tertiary)
                    }
                    KeyCap(label: key)
                }
            }
            .fixedSize()
        }
        .padding(.vertical, 6)
        .accessibilityElement(children: .combine)
    }
}

private struct KeyCap: View {
    let label: String

    var body: some View {
        Text(verbatim: label)
            .font(.system(size: 11, weight: .medium, design: .rounded))
            .foregroundStyle(.primary)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(.background.opacity(0.8), in: RoundedRectangle(cornerRadius: 5, style: .continuous))
            .overlay {
                RoundedRectangle(cornerRadius: 5, style: .continuous)
                    .strokeBorder(.separator, lineWidth: 0.75)
            }
    }
}
