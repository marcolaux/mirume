import SwiftUI

/// The handful of preferences the app keeps, in one place.
///
/// Defined as a type rather than as `@AppStorage` string literals scattered
/// across the views that read them: three of these are read in one file and
/// written in another, and a typo in a `UserDefaults` key does not fail to
/// build — it silently gives you a second, empty preference.
enum AppSettings {
    enum Key {
        /// The chimes and starglitter a rating throws off. Distinct from
        /// `viewerMuted`, which is the clip's own audio: someone reviewing
        /// rushes with the sound up still may not want the app chirping at
        /// them, and someone working in silence may still want the chime.
        static let soundEffects = "soundEffectsEnabled"
        /// Whether `Trace` writes its log. This key predates the setting, so a
        /// `defaults write` from before it keeps working.
        nonisolated static let debugLogs = "MirumeTrace"
        /// `ViewerBackground.rawValue`.
        static let viewerBackground = "viewerBackground"
        /// The clip's audio. Predates this type; named here so the Settings
        /// window and the viewer cannot disagree about it.
        static let viewerMuted = "viewerMuted"
        /// Whether the viewer's filmstrip is pinned open. A standing choice
        /// about how you work, not a per-session one — somebody who culls
        /// against the strip wants it there tomorrow too.
        static let filmstripPinned = "viewerFilmstripPinned"
        /// Playback level, 0...1. Global, like the mute beside it: how loud
        /// you review is a property of the room, not of the clip.
        static let volume = "viewerVolume"
        /// Which half of a RAW+JPEG pair the full view shows, as
        /// `PairSide.rawValue`.
        static let pairSide = "viewerPairSide"
        /// Whether the full view corrects log footage for display.
        static let appliesLogCorrection = "viewerAppliesLogCorrection"
        /// How tall the filmstrip is, in points. Dragged rather than chosen
        /// from a menu, so it is a number the user arrived at and expects to
        /// find again.
        static let filmstripHeight = "viewerFilmstripHeight"
        /// Which edge the viewer's filmstrip sits on, as
        /// `FilmstripBar.Edge.rawValue`: `left` (the default, a vertical
        /// column beside the picture) or `bottom`.
        static let filmstripEdge = "viewerFilmstripEdge"
        /// How wide the filmstrip is on the left edge, in points. Its own
        /// number, separate from the bottom strip's height: a drag on its
        /// inner edge must not have to learn the other home's size.
        static let filmstripWidth = "viewerFilmstripWidth"
        /// Whether grid tiles for files Immich holds are built from Immich's
        /// own 1440 px previews rather than decoded from the originals. On by
        /// default: it is the single largest saving the overlay offers on a
        /// NAS, and the tile it produces is the same picture.
        /// `nonisolated`: read from the thumbnail pipeline, off the main actor.
        nonisolated static let immichPreviewThumbnails = "immichPreviewThumbnails"
        /// The Settings pane last shown, as `SettingsView.Pane.rawValue`.
        /// Written by the Activity window too, so its "Immich Settings…"
        /// lands on the right pane.
        static let settingsTab = "settingsTab"
        /// Which face the inspector shows, as `InspectorMode.rawValue`: Info
        /// or Edit. Someone editing a shoot is editing the next frame too.
        static let inspectorMode = "inspectorMode"
        /// The Edit face's mode, as `EditMode.rawValue`: Easy (the default)
        /// or Advanced. A standing choice about how somebody edits.
        static let editMode = "editMode"
        /// Advanced's tab, as `EditTab.rawValue`. The key predates this type
        /// (it was the panel's own `@AppStorage`), so nobody's tab resets.
        static let editPanelTab = "editPanelTab"
        /// The Edit face's folded sections, as `ToolFold`'s comma list. Easy's
        /// ids carry an `easy.` prefix, so folding one mode folds nothing in
        /// the other.
        static let collapsedEditTools = "collapsedEditTools"
        /// Easy's layout as the user changed it, as JSON of
        /// `EasyEdit.Customization`: controls kept and controls removed,
        /// relative to the plan's set.
        static let easyControls = "easyControls"
        /// Advanced's tools the user took out, as `ToolSection` ids.
        static let advancedControls = "advancedControls"
        /// The tools a plain ⇧⌘V pastes, as `EditRecipe.Tool` raw values.
        static let pasteTools = "pasteTools"
        /// Write develop settings as Lightroom `crs:` into originals'
        /// `.xmp` sidecars. Off by default (PLAN.md, write inventory).
        static let writeDevelopSidecars = "writeDevelopSidecars"
        /// Write tags as XMP `dc:subject` keywords into originals' `.xmp`
        /// sidecars, so Lightroom, Bridge and Immich read them. Off by
        /// default; never inside Immich's own folders (PLAN.md, write
        /// inventory).
        static let writeTagSidecars = "writeTagSidecars"
        /// Write ratings and color labels as `xmp:Rating` and `xmp:Label` into
        /// originals' `.xmp` sidecars, so Lightroom and Capture One read them.
        /// Off by default; never inside Immich's own folders.
        static let writeRatingSidecars = "writeRatingSidecars"
        /// The exposure warning: clipped highlights and shadows marked on
        /// the canvas.
        static let showsClipping = "showsClippingWarning"
        /// Focus peaking (Capture One's Focus Mask) and its strength, 0…1.
        static let showsFocusPeaking = "showsFocusPeaking"
        static let focusPeakingStrength = "focusPeakingStrength"
        /// Where the compare wipe's divider stands, 0…1 of the picture's
        /// width: a setting, like peaking's strength — the next compare
        /// starts where the last one ended.
        static let compareDivider = "compareDivider"
        /// Whether the tab strip shows with one tab. Off by default: the
        /// strip hides until there is a second tab or a split (D1).
        static let alwaysShowTabBar = "alwaysShowTabBar"
    }
}

/// What sits behind the picture in the full view.
///
/// Lightroom's set, and for Lightroom's reason: a judgement about exposure and
/// about a grade is a judgement about the surround as much as the frame, and
/// the right surround depends on the work. Black flatters a low-key frame and
/// lies about its shadows; the middle gray is the one that lies least.
///
/// Absolute values, deliberately not semantic colours: this is a reference
/// surround, so it must not move when the system switches to light mode.
enum ViewerBackground: String, CaseIterable, Identifiable, Sendable {
    case black
    case darkGray
    case mediumGray
    case lightGray
    case white

    var id: String { rawValue }

    /// The default: a photographer opening a full-screen viewer for the first
    /// time expects the frame on black, the way every other viewer on the Mac
    /// presents it.
    static let `default` = ViewerBackground.black

    /// Read from defaults with a fallback, so an unset — or hand-edited —
    /// preference cannot leave the viewer with no background at all.
    static func resolved(from raw: String) -> ViewerBackground {
        ViewerBackground(rawValue: raw) ?? .default
    }

    /// Lightroom's steps, as sRGB grey levels: 0, 51, 128, 204, 255.
    var color: Color {
        switch self {
        case .black: Color(.sRGB, white: 0, opacity: 1)
        case .darkGray: Color(.sRGB, white: 0.2, opacity: 1)
        case .mediumGray: Color(.sRGB, white: 0.5, opacity: 1)
        case .lightGray: Color(.sRGB, white: 0.8, opacity: 1)
        case .white: Color(.sRGB, white: 1, opacity: 1)
        }
    }

    /// Whether chrome over this background has to be dark-on-light. The pills
    /// are a `.regularMaterial`, which follows the *system* appearance rather
    /// than what is behind it — over the light greys that makes a light pill on
    /// a light surround, with a white title in it.
    var isLight: Bool {
        switch self {
        case .black, .darkGray: false
        case .mediumGray, .lightGray, .white: true
        }
    }

    var displayName: String {
        switch self {
        case .black: String(localized: "Black")
        case .darkGray: String(localized: "Dark Gray")
        case .mediumGray: String(localized: "Medium Gray")
        case .lightGray: String(localized: "Light Gray")
        case .white: String(localized: "White")
        }
    }
}
