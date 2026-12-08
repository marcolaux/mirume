import Foundation

/// A color label on a photo or video, interoperable with Lightroom (`xmp:Label`)
/// and Capture One (`ZCOLOR_TAG_INDEX` / `xmp:Label`).
///
/// Stored in the database as its canonical English Adobe XMP name (`"Red"`,
/// `"Yellow"`, etc.) so `Rating.label` stays human-readable and backward-
/// compatible with existing rows and XMP sidecars.
public enum ColorLabel: String, CaseIterable, Sendable, Hashable, Codable {
    case red = "Red"
    case orange = "Orange"
    case yellow = "Yellow"
    case green = "Green"
    case blue = "Blue"
    case purple = "Purple"
    case pink = "Pink"

    /// Canonical Adobe XMP `xmp:Label` string.
    public var xmpName: String { rawValue }

    /// Capture One `ZVARIANTMETADATA.ZCOLOR_TAG_INDEX` value (1–7).
    public var captureOneIndex: Int {
        switch self {
        case .red: 1
        case .orange: 2
        case .yellow: 3
        case .green: 4
        case .blue: 5
        case .pink: 6
        case .purple: 7
        }
    }

    /// Maps Capture One's `ZCOLOR_TAG_INDEX` (1–7; 0 or nil means none).
    public init?(captureOneIndex: Int?) {
        switch captureOneIndex {
        case 1: self = .red
        case 2: self = .orange
        case 3: self = .yellow
        case 4: self = .green
        case 5: self = .blue
        case 6: self = .pink
        case 7: self = .purple
        default: return nil
        }
    }

    /// Parses an `xmp:Label` string written by Lightroom, Bridge, or Capture One
    /// (English or German locale defaults, plus Adobe Bridge review-set names).
    public init?(xmpLabel: String?) {
        guard let trimmed = xmpLabel?.trimmingCharacters(in: .whitespacesAndNewlines),
              !trimmed.isEmpty else { return nil }
        switch trimmed.lowercased() {
        case "red", "rot", "select": self = .red
        case "orange": self = .orange
        case "yellow", "gelb", "second": self = .yellow
        case "green", "grün", "gruen", "approved": self = .green
        case "blue", "blau", "review": self = .blue
        case "purple", "lila", "violett", "violet", "to do": self = .purple
        case "pink", "rosa", "magenta": self = .pink
        default: return nil
        }
    }
}

extension Rating {
    /// Typed view of `label`, normalized from any English/German XMP label name.
    public var colorLabel: ColorLabel? {
        get { ColorLabel(xmpLabel: label) }
        set { label = newValue?.xmpName }
    }
}
