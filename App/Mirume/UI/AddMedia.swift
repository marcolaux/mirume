import AppKit
import SwiftUI

/// The two ways photos and folders come into the app, wherever they come
/// from: the drop overlay, File menu, the toolbar's +, the empty grid and the
/// Open panel all name them with these words and symbols.
///
/// - `importSession`: browsed like a card in the slot, then copied into the
///   library by an import (PLAN.md, "Import sessions").
/// - `inPlace`: joins the library where it is, nothing copied.
enum AddMode: Int, CaseIterable, Identifiable {
    case importSession
    case inPlace

    var id: Int { rawValue }

    /// The drop zone's and the switch's label: as few words as say it.
    var title: String {
        switch self {
        case .importSession: String(localized: "Import Session")
        case .inPlace: String(localized: "Add in Place")
        }
    }

    /// The menu command, which opens the Open panel.
    var menuTitle: String {
        switch self {
        case .importSession: String(localized: "Add to Import Session…")
        case .inPlace: String(localized: "Add in Place…")
        }
    }

    var systemImage: String {
        switch self {
        case .importSession: "tray.and.arrow.down"
        case .inPlace: "folder.badge.plus"
        }
    }

    /// One line for a tooltip or the Open panel, the only place either is
    /// explained in a sentence.
    var hint: String {
        switch self {
        case .importSession: String(localized: "Browse first, then copy into your library.")
        case .inPlace: String(localized: "Stays where it is. Nothing is copied.")
        }
    }
}

/// The Open panel for adding, with the two ways as a segmented switch in its
/// accessory: the menu item picks where it starts, the switch can still
/// change its mind, and the panel's button says which it will be.
@MainActor
enum AddMediaPanel {
    static func run(mode: AddMode) -> (urls: [URL], mode: AddMode)? {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = true
        panel.allowsMultipleSelection = true
        let switcher = AddModeSwitcher(panel: panel, mode: mode)
        panel.accessoryView = switcher.view
        panel.isAccessoryViewDisclosed = true
        let response = panel.runModal()
        // Held to here: the control's target is weak.
        let chosen = switcher.mode
        guard response == .OK, !panel.urls.isEmpty else { return nil }
        return (panel.urls, chosen)
    }
}

/// The accessory's segmented control and what it changes in the panel.
@MainActor
private final class AddModeSwitcher: NSObject {
    private(set) var mode: AddMode
    let view: NSView
    private weak var panel: NSOpenPanel?
    private let control: NSSegmentedControl

    init(panel: NSOpenPanel, mode: AddMode) {
        self.mode = mode
        self.panel = panel
        let modes = AddMode.allCases
        control = NSSegmentedControl(
            labels: modes.map(\.title), trackingMode: .selectOne, target: nil, action: nil)
        for (index, item) in modes.enumerated() {
            control.setImage(
                NSImage(systemSymbolName: item.systemImage, accessibilityDescription: nil), forSegment: index)
            control.setImageScaling(.scaleProportionallyDown, forSegment: index)
            control.setToolTip(item.hint, forSegment: index)
        }
        control.segmentStyle = .automatic
        control.controlSize = .large
        control.translatesAutoresizingMaskIntoConstraints = false

        let container = NSView()
        container.translatesAutoresizingMaskIntoConstraints = false
        container.addSubview(control)
        NSLayoutConstraint.activate([
            control.centerXAnchor.constraint(equalTo: container.centerXAnchor),
            control.topAnchor.constraint(equalTo: container.topAnchor, constant: 12),
            control.bottomAnchor.constraint(equalTo: container.bottomAnchor, constant: -12),
            control.leadingAnchor.constraint(greaterThanOrEqualTo: container.leadingAnchor, constant: 20),
            container.widthAnchor.constraint(greaterThanOrEqualToConstant: 420),
        ])
        view = container
        super.init()
        control.target = self
        control.action = #selector(changed(_:))
        control.selectedSegment = mode.rawValue
        apply()
    }

    @objc private func changed(_ sender: NSSegmentedControl) {
        guard let picked = AddMode(rawValue: sender.selectedSegment) else { return }
        mode = picked
        apply()
    }

    private func apply() {
        panel?.prompt = switch mode {
        case .importSession: String(localized: "Add to Session")
        case .inPlace: String(localized: "Add")
        }
        panel?.message = mode.hint
    }
}
