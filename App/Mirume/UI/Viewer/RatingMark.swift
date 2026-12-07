import MirumeCore
import SwiftUI

/// What one rating fact sounds like, to VoiceOver: "3 stars", "Unrated",
/// "Rejected". `RatingMark` is the same fact for the eye; this is it for the
/// ear, in one place for the strip's stars, the filmstrip's tiles and a
/// clip's read-only summary.
enum RatingSpeech {
    /// - Parameter includesUnrated: false where an unrated frame should say
    ///   nothing at all — a filmstrip tile, whose marks are only drawn when
    ///   there is something to mark.
    static func spoken(_ rating: Rating, includesUnrated: Bool = true) -> String {
        if rating.isRejected { return String(localized: "Rejected") }
        if let stars = rating.stars, stars > 0 { return String(localized: "\(stars) stars") }
        return includesUnrated ? String(localized: "Unrated") : ""
    }

    /// The rating one VoiceOver step away: up adds a star (a reject or an
    /// unrated frame goes to one), down takes one away and, from one star or
    /// a reject, clears it. Five is the ceiling and unrated the floor — an
    /// adjustable that wrapped would make "one more" mean "none".
    static func stepped(_ rating: Rating, up: Bool) -> Rating {
        let stars = rating.isRejected ? 0 : (rating.stars ?? 0)
        if up { return Rating(stars: min(stars + 1, 5)) }
        return stars > 1 ? Rating(stars: stars - 1) : Rating()
    }
}

/// What one rating fact looks like, in one table.
///
/// Before it, the rated star was `.yellow` in the strip's pill and a custom
/// near-yellow over the filmstrip's tiles, and the reject was `xmark` in a
/// second custom near-red here while the strip drew `xmark.circle.fill` in
/// `.red` — the same two facts, drawn five hundred points apart, as two
/// different things. A rating cannot look like two different things; this is
/// the one place it may be said.
enum RatingMark {
    /// A rated frame: the strip shows the star count, a tile shows that there
    /// is one — one glyph, at 60 points five stars would be five smudges.
    case star
    /// A rejected frame.
    case reject
    /// A frame carrying a note. Tile furniture: the strip states the note in
    /// words.
    case note

    var systemImage: String {
        switch self {
        case .star: return "star.fill"
        case .reject: return "xmark.circle.fill"
        case .note: return "text.alignleft"
        }
    }

    var colour: Color {
        switch self {
        case .star: return .yellow
        case .reject: return .red
        case .note: return .white
        }
    }

    /// The same colour for the grid, whose tiles are AppKit.
    var nsColour: NSColor { NSColor(colour) }
}
