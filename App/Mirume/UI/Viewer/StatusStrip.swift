import MirumeCore
import MirumeDB
import MirumeDevelop
import SwiftUI

/// The viewer's status strip: the frame's facts as direct controls.
///
/// Left to right: the rendition (JPG|RAW), the log correction with its chip,
/// five stars, the compare. No expansion, no dwell, no pointer memory —
/// everything the row says is already saying something. `⌄`
/// shortcuts and keyboard actions unchanged — they update the row, which is
/// the row's way of saying what a strip says.
///
/// In the title band the row is the header's own: it fades with the lights
/// and the corner buttons on the same `pointerIdle` flag, and stays mounted
/// while the row is down — a key that lands on it still finds it there to
/// state the answer, and the same key counts the pointer back present to
/// show the row again.
///
/// One component, two homes:
///
/// - `.titleBand`: its own glass capsule in the title-bar band, centred on
///   the picture, where the row has every point of width it wants — the
///   rendition and the correction are both spoken as their two choices.
/// - `.panel`: bare controls on the panel material, left of the close and
///   toggle pair in the viewer's corner band above both faces — a toolbar
///   on a sidebar. The band shares its 28 points and 26-point centre line
///   with the pair; the row pays for its narrower living by the panel
///   economy — the segments slimmer, the correction's chip icon-only, the
///   stars a hair smaller — and states the same facts, as the same choices,
///   the title band states. Its two either/or choices wear a faint track,
///   since the bare material gives an unselected label nothing to read as
///   a control against.
///
/// `model` is the viewer's; the grid's inspector mounts nothing of this.
struct StatusStrip: View {
    let model: ViewerModel
    /// Clicking any control hands the keyboard back to the viewer, the way
    /// every other control in it does.
    let refocus: () -> Void
    /// Where the strip lives; decides its backing and the row's economy.
    var home: Home = .titleBand

    enum Home {
        /// Centred over the picture in the title band, in its own capsule.
        /// Width is free: every fact speaks as an explicit choice.
        case titleBand
        /// Bare controls on the panel material, left of the close and
        /// toggle pair in the viewer's corner band, above both faces.
        case panel

        /// The strip's home is the panel's open state: in the title band the
        /// strip is only mounted while the panel is closed, so this is also
        /// the answer `LogBadge.isQuiet` needs about whether the inspector
        /// names the profile.
        var panelIsOpen: Bool { self == .panel }
    }

    @Environment(DevelopModel.self) private var develop

    var body: some View {
        Group {
            if home == .titleBand {
                // The row keeps 3 points of glass from its capsule, the way
                // ModePill insets its segments: the selected segment's tint
                // and the star glyphs sit clear of the glass edge.
                row
                    .frame(height: 22)
                    .padding(3)
                    .glassPill()
            } else {
                // The panel's band wears no glass. Three treatments in one
                // row read as chrome stacked on chrome (the user's
                // screenshot, 2026-10-14): the capsule there was the title
                // band's framing reused, and bare controls on the panel
                // material — a toolbar on a sidebar — is what the band asks
                // for. Vertical air alone keeps it 28 tall on the
                // 26-point centre line, and the 6 points the capsule inset
                // would have paid come back to the row's width.
                //
                // When confined to a multi-selection, the subset pill sits
                // directly below `row` so `row` keeps its 26-point alignment
                // with the corner buttons and never overflows the 196-point
                // panel band width on paired stills or log clips.
                VStack(alignment: .leading, spacing: 4) {
                    row
                        .frame(height: 22)
                        .padding(.vertical, 3)
                    if let pos = model.restrictedPosition {
                        selectionIndicator(pos)
                            .padding(.bottom, 4)
                    }
                }
            }
        }
        .transition(.opacity)
    }

    /// The row: the same facts in the same order in both homes — the title
    /// band's free-width capsule, and, in the panel, the bare band beside
    /// the corner pair, whose narrower living the row pays for in the panel
    /// economy (`segmentPadding`, `LogBadge.iconOnly`, `RatingPill.starPadding`,
    /// `RatingPill.starSize`).
    @ViewBuilder
    private var row: some View {
        HStack(spacing: home == .panel ? 0 : 2) {
            if home == .titleBand, let pos = model.restrictedPosition {
                selectionIndicator(pos)
            }
            if hasPair { pairFact; groupGap }
            if showsLog { logChoice; groupGap }
            ratingBar
            if showsCompare { groupGap; compareButton }
        }
    }

    /// Compact subset counter shown while the viewer is confined to a
    /// multi-selection, with a one-click escape back to the full grid scope.
    private func selectionIndicator(_ pos: (index: Int, count: Int)) -> some View {
        let isPanel = home == .panel
        let tooltip = String(localized: "Viewing \(pos.count) selected items — click to show all")
        return HStack(spacing: 3) {
            Text("\(pos.index + 1)/\(pos.count)")
                .font(isPanel ? .caption2.monospacedDigit() : .caption.monospacedDigit())
                .foregroundStyle(.secondary)
                .accessibilityLabel(String(localized: "Item \(pos.index + 1) of \(pos.count) selected"))
            Button {
                model.clearSelectionRestriction()
                refocus()
            } label: {
                Image(systemName: "xmark.circle.fill")
                    .font(.system(size: isPanel ? 11 : 12))
                    .foregroundStyle(.secondary)
                    .contentShape(Circle())
            }
            .buttonStyle(.plain)
            .focusable(false)
            .help(tooltip)
            .accessibilityLabel(String(localized: "Show all items"))
        }
        .padding(.horizontal, isPanel ? 6 : 7)
        .padding(.vertical, 2)
        .background(.quaternary, in: Capsule())
        .help(tooltip)
    }

    /// The air between two facts in the panel's band: 10 points where the
    /// row has them, giving way toward 4 should a row ever outgrow the band
    /// (`panelStarSize` has the widths). Two points apart, the facts read as one
    /// run of glyphs rather than as separate controls (the user's review,
    /// 2026-10-14). Nothing in the title band, whose row keeps its own
    /// spacing inside the capsule.
    @ViewBuilder
    private var groupGap: some View {
        if home == .panel {
            // Flexible width only: a bare `Spacer` wrapped in a frame no
            // longer knows the stack's axis and grows both ways.
            Color.clear.frame(minWidth: 4, maxWidth: 10, maxHeight: 0)
        }
    }

    /// The panel's glyph sizes, measured against the band's 196 points
    /// (300 less the 16 inset and the corner pair's 88): an 11-point star is
    /// 14.7 wide, so the five as buttons are 83.5, and the widest rows — a
    /// still with its pair and the compare (≈178 before the gaps), a log
    /// clip with its chip (≈175) — keep their gaps. At 12 a star is 16 wide
    /// and the still's row came to ≈202. The icons take 12, whose symbols
    /// draw the same 13–14 points tall as the 11-point star. The title band
    /// keeps the sizes its capsule was drawn around.
    private static let panelStarSize: CGFloat = 11
    private static let panelGlyphSize: CGFloat = 12

    /// A pair is a pair's fact: without one — a lone still, or a clip — the
    /// control states a RAW and a JPG one of which does not exist, and
    /// switching it writes a preference and changes nothing on screen. The
    /// clip row's arithmetic needs this as much as its truthfulness does:
    /// the widest row in the panel is a clip's, and the pair button was
    /// never asked to live there.
    private var hasPair: Bool { model.currentPair != nil }

    private var showsLog: Bool {
        model.current?.kind == .video && model.resolvedComposition != nil
    }

    private var showsCompare: Bool {
        develop.canCompare || develop.compareMode != .off
    }

    // MARK: - The facts

    /// RAW or JPG, for a frame that has both: both choices, the one showing
    /// selected, in both homes. The panel once spoke it as a bare fact
    /// ("RAW", secondary text) to save width, and it read as a label rather
    /// than as something that changes (the user's review, 2026-10-14).
    private var pairFact: some View {
        let isPanel = home == .panel
        // The edited half wears a dot, so the edit can still be found after ↓
        // shows the other one. An edited pair opens on its edit.
        let edited = model.editedPairSides
        return SegmentedChoice(
            options: [
                (.jpeg, "JPG", edited.contains(.jpeg)
                    ? String(localized: "Show the JPEG the camera wrote, edited — ↓")
                    : String(localized: "Show the JPEG the camera wrote — ↓")),
                (.raw, "RAW", edited.contains(.raw)
                    ? String(localized: "Show the RAW, rendered by Core Image, edited — ↓")
                    : String(localized: "Show the RAW, rendered by Core Image — ↓")),
            ],
            selection: model.pairSide,
            groupLabel: "Rendition",
            marked: edited,
            segmentPadding: isPanel ? 6 : 9,
            showsTrack: isPanel
        ) { side in
            model.selectPairSide(side)
            refocus()
        }
        .frame(height: 22)
    }

    /// The log correction, as long as there is one. The chip says *who
    /// decided* — the one place a camera-wide answer can be changed in the
    /// title band, and while the panel is open the badge is never quiet
    /// (`isQuiet`).
    @ViewBuilder
    private var logChoice: some View {
        let isPanel = home == .panel
        HStack(spacing: isPanel ? 4 : 8) {
            SegmentedChoice(
                options: [
                    (false, "LOG", String(localized: "As shot — the log signal, uncorrected — ↓")),
                    (true, "709", String(localized: "Corrected for display (Rec.709) — ↓")),
                ],
                selection: model.appliesLogCorrection,
                groupLabel: "Log Correction",
                segmentPadding: isPanel ? 6 : 9,
                showsTrack: isPanel
            ) { enabled in
                model.setLogCorrection(enabled: enabled)
                refocus()
            }
            .frame(height: 22)
            if let treatment = model.logTreatment, let item = model.current {
                LogBadge(item: item, treatment: treatment, model: model,
                         panelIsOpen: home.panelIsOpen, refocus: refocus,
                         iconOnly: isPanel)
            }
        }
    }

    /// The rating, always its whole control: the five stars, each of them the
    /// click that rates.
    private var ratingBar: some View {
        let isPanel = home == .panel
        return RatingPill(
            rating: model.currentRating,
            itemID: model.currentID,
            // No air of its own in the panel: the band's gaps space the row.
            starPadding: isPanel ? 0 : 9,
            starSize: isPanel ? Self.panelStarSize : nil
        ) { newRating in
            model.rate(newRating)
            refocus()
        }
    }

    /// Off / Split / Wipe in one button, cycling exactly as `Y` does; off
    /// shows the glyph subdued, on, it reads in the tint — a live mode should
    /// read as on. `canCompare` gates the button, and a running compare is
    /// never disabled: the way out never waits, the old pill's rule kept
    /// exactly. The slot is one glyph wide, so turning a compare on or off
    /// never shifts the row.
    private var compareButton: some View {
        let on = develop.compareMode != .off
        let isPanel = home == .panel
        return Button {
            develop.setCompare(nextCompareMode)
            refocus()
        } label: {
            Image(systemName: "square.split.2x1")
                .font(.system(size: isPanel ? Self.panelGlyphSize : 13, weight: .medium))
                // Off reads as an ordinary control, secondary like its
                // neighbours; tertiary made an available compare look
                // disabled. `.disabled` below dims the one that is.
                .foregroundStyle(on ? AnyShapeStyle(.tint) : AnyShapeStyle(.secondary))
                // A 24-point target at least, both ways: 24 (panel) or 26
                // wide, and 24 tall inside the 22-point row — the negative
                // padding hands the row back its 22, so only the clickable
                // area grows into the strip's air above and below.
                .frame(width: isPanel ? 24 : 26, height: 24)
                .contentShape(.rect)
                .padding(.vertical, -1)
        }
        .buttonStyle(.plain)
        .focusable(false)
        .disabled(!on && !develop.canCompare)
        .help(String(localized: "Before/After compare — click to cycle, Y cycles"))
        .accessibilityLabel(String(localized: "Before/After compare"))
        // The mode the tint shows, in words.
        .accessibilityValue(compareModeName)
    }

    private var compareModeName: Text {
        switch develop.compareMode {
        case .off: Text("Off")
        case .split: Text("Split")
        case .wipe: Text("Wipe")
        }
    }

    private var nextCompareMode: CompareMode {
        switch develop.compareMode {
        case .off: .split
        case .split: .wipe
        case .wipe: .off
        }
    }
}

// MARK: - Shared pieces

/// Two mutually exclusive labels, one selected. Used for RAW/JPG and the log
/// correction, so the either/or controls over the picture cannot drift into
/// looking like different kinds of control.
struct SegmentedChoice<Value: Hashable>: View {
    let options: [(value: Value, label: String, help: String)]
    let selection: Value
    /// What VoiceOver calls the pair as a whole ("Log Correction"): the
    /// segments alone say "LOG" and "709" with nothing to say what of.
    let groupLabel: LocalizedStringKey
    /// Options wearing a small dot after their label: an edit on that side.
    var marked: Set<Value> = []
    /// Each label's horizontal air. The band beside the viewer's corner pair
    /// pays for its width with 6; the free-width title band keeps 9.
    var segmentPadding: CGFloat = 9
    /// A faint capsule behind both segments, the way a system segmented
    /// control draws its track. The title band's glass capsule already says
    /// "control"; on the panel's bare material, the unselected label alone
    /// read as text. The track keeps the 22-point height: two points of it
    /// around segments a point slimmer each way.
    var showsTrack = false
    let select: (Value) -> Void

    var body: some View {
        HStack(spacing: 2) {
            ForEach(options, id: \.value) { option in
                let isSelected = option.value == selection
                Button { select(option.value) } label: {
                    HStack(spacing: 3) {
                        Text(option.label)
                        if marked.contains(option.value) {
                            Circle().frame(width: 4, height: 4)
                        }
                    }
                        .font(.caption.weight(.semibold))
                        .padding(.horizontal, segmentPadding)
                        .padding(.vertical, showsTrack ? 2 : 3)
                        .background { if isSelected { Capsule().fill(.tint) } }
                        .foregroundStyle(
                            isSelected ? AnyShapeStyle(.white) : AnyShapeStyle(.secondary)
                        )
                        // The whole segment takes the click. A plain button
                        // hit-tests what its label draws, and an unselected
                        // segment draws only its letters — the padding
                        // around them was dead.
                        .contentShape(.capsule)
                }
                .help(option.help)
                // The chosen segment says so, and the dot's edit is said in
                // words — a dot is not something VoiceOver reads.
                .accessibilityAddTraits(isSelected ? .isSelected : [])
                .accessibilityValue(marked.contains(option.value) ? Text("Edited") : Text(verbatim: ""))
            }
        }
        .padding(showsTrack ? 2 : 0)
        .background { if showsTrack { Capsule().fill(.quaternary) } }
        .buttonStyle(.plain)
        .focusable(false)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(Text(groupLabel))
    }
}

/// Log correction's chip: says what is being assumed, and is the one click
/// that changes it.
///
/// A high-confidence detection — Apple's own tag, Sony's own XML — corrects
/// without a chip, because badging a certainty is noise; it reappears while
/// the strip is in the panel (the inspector names the profile), so the choice
/// is still reachable for a clip whose camera was confidently wrong. Anything
/// less says so on screen: a wrongly corrected clip looks crushed and
/// contrasty, and the badge is what makes that one glance from being noticed
/// rather than mistaken for the footage.
struct LogBadge: View {
    let item: Asset
    let treatment: LogTreatment
    let model: ViewerModel
    /// Whether the strip is inside the open panel — the header row's home,
    /// not the inspector's pinned state read off the model: the strip moves
    /// home when the panel is *peeked* too, and quiet-ness has to follow it
    /// (see `isQuiet`).
    let panelIsOpen: Bool
    /// Like every other control: choosing from the menu moves keyboard focus
    /// to it, and without handing it back the arrows and Esc go dead.
    let refocus: () -> Void
    /// Whether the chip speaks icon-only — the panel's band row pays for its
    /// width beside the viewer's corner pair with this, and the Info face
    /// names the profile. The `help` then says what the name said — with the
    /// name gone from the row, the tooltip is what keeps it readable, so it
    /// stays on in this form.
    var iconOnly = false

    /// Static so the bar containing this can ask whether it is about to hold
    /// nothing but a hidden badge, and skip drawing itself.
    static func isQuiet(_ treatment: LogTreatment, panelIsOpen: Bool) -> Bool {
        // The panel's home is the way back to this menu for everything hidden
        // below: it names the profile, so the control that changes it has to
        // be reachable at the same time.
        if panelIsOpen { return false }
        // A clip quietly ignoring its camera's setting always shows, whatever
        // the confidence: this chip is the only place that state is visible.
        if treatment.overridesItsCamera { return false }
        // Nothing detected, or a camera that said "not log": no chip. An
        // affordance on every ordinary clip in the library is not unobtrusive.
        guard treatment.profile != nil else { return true }
        return treatment.confidence == .high
    }

    private var isQuiet: Bool { Self.isQuiet(treatment, panelIsOpen: panelIsOpen) }

    var body: some View {
        if !isQuiet {
            Menu {
                Section("Interpret as") {
                    ForEach(LogProfile.allCases.filter { $0 != .userLUT }, id: \.self) { profile in
                        Button {
                            model.setLogProfile(profile, appliesToCamera: false)
                            refocus()
                        } label: {
                            if profile == treatment.profile {
                                Label(profile.displayName, systemImage: "checkmark")
                            } else {
                                Text(profile.displayName)
                            }
                        }
                    }
                }
                Button("Not Log") {
                    model.setLogProfile(nil, appliesToCamera: false)
                    refocus()
                }

                // A clip with its own answer ignores the camera-wide one —
                // correctly, and invisibly unless this says so. Someone who sets
                // "every clip from this body is V-Log" and watches this one stay
                // flat has no other way to find out why.
                // A virtual copy with an answer of its own: the way back is to
                // follow its original, whatever the original is following.
                if treatment.isCopysOwnAnswer {
                    Divider()
                    Section("This copy has its own setting") {
                        Button("Use the Original’s Setting") {
                            model.useCameraSetting()
                            refocus()
                        }
                    }
                }

                if treatment.overridesItsCamera, let override = treatment.cameraOverride {
                    Divider()
                    Section("This clip has its own setting") {
                        Button("Use \(override.displayName) from this camera") {
                            model.useCameraSetting()
                            refocus()
                        }
                    }
                }

                // The rule that makes this worth doing at all: one answer here
                // settles every clip from the same body, in every project.
                if let camera = item.cameraModel {
                    Divider()
                    Section("Every clip from \(camera)") {
                        ForEach(LogProfile.allCases.filter { $0 != .userLUT }, id: \.self) { profile in
                            Button(profile.displayName) {
                                model.setLogProfile(profile, appliesToCamera: true)
                                refocus()
                            }
                        }
                        Button("Not Log") {
                            model.setLogProfile(nil, appliesToCamera: true)
                            refocus()
                        }
                    }
                }
            } label: {
                let label = Label {
                    Text(treatment.profile?.displayName ?? String(localized: "Interpret as Log…"))
                        .lineLimit(1)
                } icon: {
                    Image(systemName: icon)
                }
                // Icon-only keeps the text for accessibility and the menu's
                // own voice; it is the row's width, not the meaning, that
                // loses the name.
                if iconOnly {
                    label.labelStyle(.iconOnly)
                } else {
                    label.labelStyle(.titleAndIcon)
                }
            }
            .menuStyle(.borderlessButton)
            // Icon-only, the chip is one glyph among the band's glyphs; the
            // menu arrow beside it cost the row width it does not have.
            .menuIndicator(iconOnly ? .hidden : .automatic)
            .fixedSize()
            // Icon-only, the chip is a glyph in the panel's band and takes
            // the band's glyph size; with its name it stays caption text.
            .font(iconOnly ? .system(size: 12) : .caption)
            .help(helpText)
        }
    }

    private var icon: String {
        if treatment.overridesItsCamera { return "person.crop.circle.badge.exclamationmark" }
        if treatment.isUserSpecified { return "person.crop.circle" }
        if treatment.isCorrected { return "wand.and.sparkles" }
        return "questionmark.circle"
    }

    private var helpText: String {
        if treatment.overridesItsCamera, let override = treatment.cameraOverride {
            return String(localized: "This clip has its own setting, so it is not following \(override.displayName) from its camera.")
        }
        guard let profile = treatment.profile else {
            return String(localized: "No log profile detected. The file is untouched either way.")
        }
        if treatment.isCorrected {
            return String(localized: "Showing \(profile.displayName) corrected for display. The file is untouched.")
        }
        if treatment.isUserSpecified {
            // The two profiles whose maths no vendor published. Saying which
            // file is missing beats a badge that silently does nothing.
            return String(localized: "\(profile.displayName) needs the vendor's .cube in the LUT folder.")
        }
        return String(localized: "This may be \(profile.displayName). Nothing has been changed.")
    }
}

/// Stars, or the rejection mark. One definition, drawn in the strip's rating
/// control and in a clip's read-only summary, so a rating cannot look like
/// two different things depending on what it is attached to.
struct RatingGlyphs: View {
    let rating: Rating
    /// Help for the reject mark, set by the mounts where the mark is the
    /// button (a clicked reject clears); the read-only mounts leave nil, and
    /// a tooltip that promises a click must not appear where there is none.
    var rejectHelp: String? = nil
    /// The glyphs' size; nil keeps whatever the surroundings say — the
    /// read-only mounts sit in caption-weight contexts and want to stay in
    /// them. The panel's band row sets 11 (see `StatusStrip.panelStarSize`).
    var fontSize: CGFloat? = nil
    /// The click on a star, by its number — nil for the read-only mounts.
    /// Set, every star is a button of its own and the reject mark is the
    /// button that clears (`clear`). Buttons rather than one tap gesture
    /// over the row: the one tap gesture there was dead to the click in the
    /// panel's band (the user's review, 2026-10-14), while the buttons
    /// beside it — segments, compare, the corner pair — answered. Measured
    /// in a harness: a `Button` in a transparent title band receives the
    /// click. Why the gesture did not was not isolated (synthetic events
    /// never reach a tap gesture, so the harness cannot say).
    var rate: ((Int) -> Void)? = nil
    /// The click on the reject mark.
    var clear: (() -> Void)? = nil
    /// The star under the pointer, for the preview a hover gives: the stars
    /// up to it light, so the click's answer shows before it is given.
    @State private var hovered: Int?
    @Environment(\.colorScheme) private var colorScheme

    /// The star's colour for the surface it is drawn on. The system yellow
    /// is the star everywhere it sits on dark — the photograph's chrome, the
    /// grid's badges — but on the panel's light material it nearly vanished
    /// (the user's screenshot, 2026-10-14). A deeper amber there keeps it a
    /// gold star and gives it an edge against the grey.
    private var starColour: Color {
        colorScheme == .light ? Self.lightStar : RatingMark.star.colour
    }

    private static let lightStar = Color(red: 0.91, green: 0.61, blue: 0)

    /// The space star positions are reported in, so a burst can be thrown
    /// from the star that changed rather than from the middle of the pill.
    static let coordinateSpace = "ratingPill"

    var body: some View {
        Group {
            if let fontSize {
                content.font(.system(size: fontSize))
            } else {
                content
            }
        }
        // To VoiceOver the row is the rating in words, not five glyph names.
        // The strip's clickable row is spoken by `RatingPill` instead, as one
        // adjustable, which replaces this.
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(verbatim: RatingSpeech.spoken(rating)))
    }

    @ViewBuilder
    private var content: some View {
        if rating.isRejected {
            let mark = Label("Rejected", systemImage: RatingMark.reject.systemImage)
                .foregroundStyle(RatingMark.reject.colour)
            if let clear {
                Button(action: clear) {
                    mark
                        .frame(maxHeight: .infinity)
                        .contentShape(.rect)
                        .padding(.vertical, -1)
                }
                .buttonStyle(.plain)
                .focusable(false)
                .help(rejectHelp ?? "")
            } else if let rejectHelp {
                mark.help(rejectHelp)
            } else {
                mark
            }
        } else {
            // Rated or not, the same five places: unrated is the whole row
            // outlined, ready to be rated by click.
            let stars = rating.stars ?? 0
            // Interactive, the stars touch: each button's own point of air on
            // either side stands in for the row's two of spacing, so a click
            // between two stars lands on one of them rather than on nothing.
            HStack(spacing: rate == nil ? 2 : 0) {
                ForEach(1...5, id: \.self) { star in
                    starView(star, given: stars)
                }
            }
            .onHover { inside in if !inside { hovered = nil } }
        }
    }

    @ViewBuilder
    private func starView(_ star: Int, given stars: Int) -> some View {
        // Under a hover the row shows what the click would give — the
        // hovered count, or none for the given star clicked again (it takes
        // the rating back): stars it would light fill, stars it would put
        // out go to outline. At full strength, the way a rating row's hover
        // reads anywhere — a half-strength preview was all but invisible on
        // the panel's light material (the user's screenshot, 2026-10-14).
        let shown = hovered.map { $0 == stars ? 0 : $0 } ?? stars
        let isLit = star <= shown
        let glyph = Image(systemName: isLit ? RatingMark.star.systemImage : "star")
            .foregroundStyle(isLit ? AnyShapeStyle(starColour) : AnyShapeStyle(.secondary))
            .contentTransition(.symbolEffect(.replace))
            .background {
                GeometryReader { geometry in
                    let frame = geometry.frame(in: .named(Self.coordinateSpace))
                    Color.clear.preference(
                        key: StarAnchors.self,
                        value: [star: CGPoint(x: frame.midX, y: frame.midY)]
                    )
                }
            }
        if let rate {
            Button {
                // The preview ends with the click: left standing, it would
                // show the click-again answer (none) over the rating just
                // given. The next star the pointer enters starts it again.
                hovered = nil
                rate(star)
            } label: {
                glyph
                    .padding(.horizontal, 1)
                    // 24 tall to the pointer in the strip's 22-point row:
                    // the frame takes what the negative padding proposes,
                    // and lays out at the row's height again.
                    .frame(maxHeight: .infinity)
                    .contentShape(.rect)
                    .padding(.vertical, -1)
            }
            .buttonStyle(.plain)
            .focusable(false)
            .onHover { inside in if inside { hovered = star } }
        } else {
            glyph
        }
    }
}

/// Where each star sits, collected from the glyphs themselves. Measured
/// rather than computed: the row's metrics come from the font and the symbol,
/// and a hand-derived position would be right until either changed.
struct StarAnchors: PreferenceKey {
    static let defaultValue: [Int: CGPoint] = [:]

    static func reduce(value: inout [Int: CGPoint], nextValue: () -> [Int: CGPoint]) {
        value.merge(nextValue()) { _, new in new }
    }
}

/// The rating as a control: five stars in a row, the given ones in colour,
/// the rest subdued, each a click to rate. The star already given takes its
/// rating back — a control that cannot undo its own gesture is half a
/// control. Mounted where the strip's row shows it, in both homes, and never
/// a collapsed form: the star row *is* the surface the keyboard updates.
///
/// The celebration — the glitter sweep, the chime — belongs to the rating
/// change, and the row stays mounted while the title band's row is down, so
/// every keyboard rating has its home and the key lifts the header to show
/// it. The change is detected against the frame *and* its rating (`Shown`),
/// so an arrow that moves to a differently rated frame is a navigation, not
/// a celebration.
struct RatingPill: View {
    let rating: Rating
    /// Which frame the rating belongs to, for the same guard `Shown` draws.
    let itemID: AssetID?
    /// The star row's horizontal air, and its glyph size: the panel's band
    /// row pays for its width beside the viewer's corner pair with a slimmer
    /// row and smaller glyph; the free-width title band keeps the defaults.
    var starPadding: CGFloat = 9
    /// nil keeps the surroundings' size, the way `RatingGlyphs` does.
    var starSize: CGFloat? = nil
    /// Clicking a star gives that rating. The strip owns the write.
    let rate: (Rating) -> Void

    /// The reject mark's own help — the marks here are clickable.
    private let rejectHelp = String(localized: "Rejected — click to clear, 0–5 rates")

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    /// Its own switch, not the clip's. Muting a clip is about *this* clip and
    /// gets toggled ten times an hour; whether the app chimes back at a rating
    /// is a standing preference, and reading one off the other meant someone
    /// who turned the sound on to hear a take also turned the chimes on.
    @AppStorage(AppSettings.Key.soundEffects) private var soundEffects = true
    @State private var starAnchors: [Int: CGPoint] = [:]
    /// The sweep of light across the row, as a position from left of it to
    /// right of it.
    @State private var shine: CGFloat = -1
    /// A warm glow that flares on a change and settles.
    @State private var glow: Double = 0
    /// The little jump a caught item makes.
    @State private var pop: CGFloat = 1
    @State private var bursts: [Glitter.Burst] = []

    private var hasContent: Bool { rating.isRejected || rating.stars != nil }

    /// What a change is detected against: the frame *and* its rating, in one
    /// value, so a navigation that changes both is one event rather than two
    /// whose order is not promised.
    private struct Shown: Equatable {
        var itemID: AssetID?
        var rating: Rating
    }

    var body: some View {
        RatingGlyphs(
            rating: rating,
            rejectHelp: rejectHelp,
            fontSize: starSize,
            rate: tap(star:),
            clear: { rate(Rating()) }
        )
            .padding(.horizontal, starPadding)
            .frame(height: 22)
            // Light only: a shape in an overlay takes the click, and these
            // lie over the stars' own buttons.
            .overlay { sunshine.allowsHitTesting(false) }
            .shadow(color: Color(red: 1, green: 0.85, blue: 0.4).opacity(0.75 * glow), radius: 22 * glow)
            .scaleEffect(pop)
            .coordinateSpace(name: RatingGlyphs.coordinateSpace)
            .onPreferenceChange(StarAnchors.self) { anchors in
                starAnchors = anchors
            }
            .overlay { Glitter.Layer(bursts: bursts).allowsHitTesting(false) }
            .onChange(of: Shown(itemID: itemID, rating: rating)) { was, now in
                guard was.itemID == now.itemID, was.rating != now.rating else { return }
                if hasContent { celebrate() }
            }
            // One adjustable "Rating" for VoiceOver rather than five star
            // buttons: five targets read as "button, button, button…" with
            // nothing to say which count each gives, while one element says
            // the rating ("3 stars", "Unrated", "Rejected") and the arrows
            // step it a star at a time (`RatingSpeech.stepped`). The reject
            // the `x` key gives is a named action. The pointer's five
            // buttons are untouched.
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(Text("Rating"))
            .accessibilityValue(Text(verbatim: RatingSpeech.spoken(rating)))
            .accessibilityAdjustableAction { direction in
                switch direction {
                case .increment: rate(RatingSpeech.stepped(rating, up: true))
                case .decrement: rate(RatingSpeech.stepped(rating, up: false))
                @unknown default: break
                }
            }
            .accessibilityAction(named: Text("Reject")) {
                rate(Rating(stars: nil, isRejected: true))
            }
    }

    /// Light through the row: a soft diagonal band that sweeps once, over a
    /// warm tint that flares and fades. Clipped to a capsule so it reads as
    /// something happening *inside* the control rather than a thing laid on
    /// top.
    private var sunshine: some View {
        GeometryReader { geometry in
            let width = geometry.size.width
            ZStack {
                Capsule().fill(Color(red: 1, green: 0.8, blue: 0.35).opacity(0.28 * glow))
                Capsule()
                    .fill(
                        LinearGradient(
                            colors: [.clear, .white.opacity(0.10), .white.opacity(0.75), .white.opacity(0.10), .clear],
                            startPoint: .topLeading, endPoint: .bottomTrailing
                        )
                    )
                    .frame(width: width * 0.55)
                    .rotationEffect(.degrees(-18))
                    .offset(x: shine * width)
                    .blendMode(.plusLighter)
            }
            .clipShape(Capsule())
        }
    }

    /// A star's click: that rating, or — the star already given, clicked
    /// once more — the rating taken back.
    private func tap(star: Int) {
        if rating.stars == star { rate(Rating()) } else { rate(Rating(stars: star)) }
    }

    /// Where the burst is thrown from: the star that just changed.
    ///
    /// Which star that is, is the new count — the one that just lit, or the
    /// one the count fell back to. A rating of zero and a reject have no star
    /// of their own, so they throw from the middle of the row, which is the
    /// average of the anchors and needs no second measurement.
    private var burstOrigin: CGPoint {
        guard !starAnchors.isEmpty else { return .zero }
        if !rating.isRejected, let stars = rating.stars, stars >= 1,
           let anchor = starAnchors[min(stars, 5)] {
            return anchor
        }
        let points = starAnchors.values
        return CGPoint(
            x: points.map(\.x).reduce(0, +) / Double(points.count),
            y: points.map(\.y).reduce(0, +) / Double(points.count)
        )
    }

    private func celebrate() {
        if soundEffects { RatingChime.shared.play(for: rating) }
        guard !reduceMotion else {
            // A flare and nothing flying: the confirmation without the motion.
            withAnimation(.easeOut(duration: 0.15)) { glow = 1 }
            withAnimation(.easeIn(duration: 0.8).delay(0.15)) { glow = 0 }
            return
        }
        // The sweep starts off the left edge every time; without the reset a
        // second press mid-sweep would animate from wherever it had got to.
        var reset = Transaction()
        reset.disablesAnimations = true
        withTransaction(reset) { shine = -1 }
        withAnimation(.easeInOut(duration: 0.75)) { shine = 1 }

        withAnimation(.easeOut(duration: 0.12)) { glow = 1 }
        withAnimation(.easeIn(duration: 0.9).delay(0.12)) { glow = 0 }

        withAnimation(.spring(response: 0.22, dampingFraction: 0.4)) { pop = 1.14 }
        withAnimation(.spring(response: 0.35, dampingFraction: 0.6).delay(0.12)) { pop = 1 }

        let burst = Glitter.Burst.random(for: rating, origin: burstOrigin)
        bursts.append(burst)
        Task {
            try? await Task.sleep(for: .seconds(burst.lifetime))
            bursts.removeAll { $0.id == burst.id }
        }
    }
}

/// The starglitter a caught item throws off.
///
/// Cosmetic, and built to cost nothing when nothing is happening: a burst is a
/// dozen views for about a second, and none exist otherwise. Every burst is
/// drawn afresh from a few random choices — the spread, the count, the
/// glyphs, the palette — so a run of ratings does not play the same clip a
/// hundred times over. Videogame pickups get this right: the reward is not the
/// animation, it is that the animation is never quite the one you just saw.
enum Glitter {
    struct Spark: Identifiable {
        let id = UUID()
        var angle: Double
        var distance: CGFloat
        var size: CGFloat
        var symbol: String
        var color: Color
        var spin: Double
        var delay: Double
        var duration: Double
        /// A little upward lift at the start, so a spark thrown downward
        /// still arcs rather than simply dropping.
        var lift: CGFloat
    }

    struct Burst: Identifiable {
        let id = UUID()
        var sparks: [Spark]
        /// Where it is thrown from, in the pill's coordinate space.
        var origin: CGPoint
        var lifetime: Double {
            (sparks.map { $0.delay + $0.duration }.max() ?? 0) + 0.1
        }

        /// Three spreads, three palettes, a handful of glyph mixes, and a
        /// random count on top, so the same rating never quite looks the same.
        static func random(for rating: Rating, origin: CGPoint) -> Burst {
            enum Spread: CaseIterable { case ring, fountain, spray }
            let spread = Spread.allCases.randomElement() ?? .ring
            let palette: [Color] = rating.isRejected
                ? [Color(red: 1, green: 0.35, blue: 0.3), Color(red: 1, green: 0.6, blue: 0.5), .white]
                : [
                    [Color(red: 1, green: 0.82, blue: 0.2), Color(red: 1, green: 0.93, blue: 0.55), .white],
                    [Color(red: 1, green: 0.75, blue: 0.3), Color(red: 1, green: 0.6, blue: 0.55), Color(red: 1, green: 0.95, blue: 0.75)],
                    [.white, Color(red: 0.95, green: 0.9, blue: 1), Color(red: 1, green: 0.85, blue: 0.4)],
                ].randomElement() ?? [.yellow, .white]
            let glyphs: [String] = [
                ["sparkle", "sparkle", "star.fill"],
                ["sparkle", "sparkles", "star.fill", "circle.fill"],
                ["star.fill", "star.fill", "sparkle"],
            ].randomElement() ?? ["sparkle"]
            let count = rating.isRejected ? Int.random(in: 5...8) : Int.random(in: 9...16)

            let sparks = (0..<count).map { index -> Spark in
                let angle: Double
                switch spread {
                case .ring:
                    angle = Double(index) / Double(count) * .pi * 2 + .random(in: -0.25...0.25)
                case .fountain:
                    angle = -.pi / 2 + .random(in: -1.0...1.0)
                case .spray:
                    angle = .random(in: 0...(.pi * 2))
                }
                return Spark(
                    angle: angle,
                    distance: .random(in: 28...78),
                    size: .random(in: 7...15),
                    symbol: glyphs.randomElement() ?? "sparkle",
                    color: palette.randomElement() ?? .yellow,
                    spin: .random(in: -200...200),
                    delay: .random(in: 0...0.12),
                    duration: .random(in: 0.55...0.95),
                    lift: spread == .fountain ? .random(in: 0...10) : .random(in: 0...22)
                )
            }
            return Burst(sparks: sparks, origin: origin)
        }
    }

    struct Layer: View {
        let bursts: [Burst]

        var body: some View {
            ZStack {
                Color.clear
                ForEach(bursts) { burst in
                    ForEach(burst.sparks) { spark in
                        SparkView(spark: spark).position(burst.origin)
                    }
                }
            }
        }
    }

    /// One spark: it flies outward, spins, brightens for an instant and is
    /// gone. `progress` is the only thing animated, and every visual property
    /// is read off it, so one animation carries the whole flight.
    struct SparkView: View {
        let spark: Spark
        @State private var progress: CGFloat = 0

        var body: some View {
            let eased = progress
            let x = cos(spark.angle) * spark.distance * eased
            // Up first, then the outward line: the lift fades as the flight
            // does, which is what makes it read as thrown rather than slid.
            let y = sin(spark.angle) * spark.distance * eased - spark.lift * sin(Double(eased) * .pi)
            Image(systemName: spark.symbol)
                .font(.system(size: spark.size, weight: .bold))
                .foregroundStyle(spark.color)
                .shadow(color: spark.color.opacity(0.9), radius: 3)
                .rotationEffect(.degrees(spark.spin * eased))
                // Pops in, hangs, and shrinks away as it fades.
                .scaleEffect(eased < 0.2 ? 0.3 + eased * 3.5 : 1.0 - (eased - 0.2) * 0.6)
                .opacity(eased < 0.6 ? 1 : 1 - (eased - 0.6) / 0.4)
                .offset(x: x, y: y)
                .onAppear {
                    withAnimation(.easeOut(duration: spark.duration).delay(spark.delay)) {
                        progress = 1
                    }
                }
        }
    }
}