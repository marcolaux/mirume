import AppKit
import MirumeCore
import SwiftUI

extension ColorLabel {
    var swiftUIColor: Color {
        switch self {
        case .red: Color(red: 0.92, green: 0.26, blue: 0.24)
        case .orange: Color(red: 0.96, green: 0.56, blue: 0.16)
        case .yellow: Color(red: 0.94, green: 0.78, blue: 0.18)
        case .green: Color(red: 0.24, green: 0.76, blue: 0.38)
        case .blue: Color(red: 0.24, green: 0.56, blue: 0.96)
        case .purple: Color(red: 0.68, green: 0.36, blue: 0.88)
        case .pink: Color(red: 0.94, green: 0.40, blue: 0.68)
        }
    }

    var nsColor: NSColor {
        switch self {
        case .red: NSColor(srgbRed: 0.92, green: 0.26, blue: 0.24, alpha: 1)
        case .orange: NSColor(srgbRed: 0.96, green: 0.56, blue: 0.16, alpha: 1)
        case .yellow: NSColor(srgbRed: 0.94, green: 0.78, blue: 0.18, alpha: 1)
        case .green: NSColor(srgbRed: 0.24, green: 0.76, blue: 0.38, alpha: 1)
        case .blue: NSColor(srgbRed: 0.24, green: 0.56, blue: 0.96, alpha: 1)
        case .purple: NSColor(srgbRed: 0.68, green: 0.36, blue: 0.88, alpha: 1)
        case .pink: NSColor(srgbRed: 0.94, green: 0.40, blue: 0.68, alpha: 1)
        }
    }

    var localizedName: String {
        switch self {
        case .red: String(localized: "Red")
        case .orange: String(localized: "Orange")
        case .yellow: String(localized: "Yellow")
        case .green: String(localized: "Green")
        case .blue: String(localized: "Blue")
        case .purple: String(localized: "Purple")
        case .pink: String(localized: "Pink")
        }
    }
}
