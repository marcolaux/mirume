import AppKit
import MirumeCore
import MirumeDevelop
import MirumeDB
import MirumeIngest

/// One tile.
///
/// Plain AppKit rather than the `NSHostingConfiguration` the plan assumed:
/// that API is UIKit-only, and macOS's `NSCollectionViewItem` has no
/// `contentConfiguration` at all. A layer-backed view is also simply the
/// cheaper thing to recycle two hundred of during a flick scroll.
@MainActor
final class AssetCell: NSCollectionViewItem {
    static let captionHeight: CGFloat = 18
    private static let importedOpacity: Float = 0.4

    private let groupBackdropLayer = CALayer()
    private let groupRailLayer = CALayer()
    private let thumbnailLayer = CALayer()
    private let placeholderLayer = CALayer()
    private let caption = NSTextField(labelWithString: "")
    private let badge = NSTextField(labelWithString: "")
    /// A second, smaller pill for "somebody has written about this frame".
    /// Its own view rather than more text in `badge`, because the two answer
    /// different questions and the format pill must not move or change width
    /// when a note is added.
    private let noteBadge = NSTextField(labelWithString: "")
    private let selectionLayer = CALayer()

    private var loadTask: Task<Void, Never>?
    private var shownID: AssetID?
    private var copyGroup: GridContents.CopyGroupPosition?
    /// What the tile was configured with, kept for VoiceOver. Stored, not
    /// spoken: the label is built only when accessibility asks, so a flick
    /// scroll pays one struct copy per configure and no string work.
    private var accessibilityFacts: AccessibilityFacts?
    /// The viewer's way in for VoiceOver's press (VO-Space), which has no
    /// double-click to ride on. Set once per cell by the controller.
    var onAccessibilityOpen: ((AssetID) -> Void)?

    private struct AccessibilityFacts {
        var item: Asset
        var rating: Rating
        var pairedRawName: String?
        var hasNote: Bool
        var isEdited: Bool
        var isImported: Bool
        var copyGroupCount: Int?
    }

    override var isSelected: Bool {
        didSet { updateSelection() }
    }

    // MARK: - Construction

    override func loadView() {
        let container = AppearanceObservingView()
        container.wantsLayer = true
        container.onAppearanceChange = { [weak self] in self?.resolveColors() }
        view = container

        groupBackdropLayer.backgroundColor = NSColor.controlAccentColor.withAlphaComponent(0.08).cgColor
        groupBackdropLayer.cornerRadius = 6
        groupBackdropLayer.isHidden = true
        groupBackdropLayer.actions = ["bounds": NSNull(), "position": NSNull(), "hidden": NSNull(), "maskedCorners": NSNull()]

        groupRailLayer.backgroundColor = NSColor.controlAccentColor.withAlphaComponent(0.65).cgColor
        groupRailLayer.cornerRadius = 1.5
        groupRailLayer.isHidden = true
        groupRailLayer.actions = ["bounds": NSNull(), "position": NSNull(), "hidden": NSNull(), "maskedCorners": NSNull()]

        placeholderLayer.backgroundColor = NSColor.quaternaryLabelColor.cgColor
        placeholderLayer.cornerRadius = 4

        thumbnailLayer.contentsGravity = .resizeAspect
        thumbnailLayer.masksToBounds = true
        thumbnailLayer.cornerRadius = 4
        // Implicit animations on `contents` turn every recycled cell into a
        // quarter-second cross-fade, which reads as smear during a fast scroll.
        thumbnailLayer.actions = [
            "contents": NSNull(), "bounds": NSNull(), "position": NSNull(), "hidden": NSNull(),
        ]

        selectionLayer.borderColor = NSColor.controlAccentColor.cgColor
        selectionLayer.borderWidth = 3
        selectionLayer.cornerRadius = 5
        selectionLayer.isHidden = true

        container.layer?.addSublayer(groupBackdropLayer)
        container.layer?.addSublayer(placeholderLayer)
        container.layer?.addSublayer(thumbnailLayer)
        container.layer?.addSublayer(groupRailLayer)
        container.layer?.addSublayer(selectionLayer)

        caption.font = .systemFont(ofSize: 10)
        caption.textColor = .secondaryLabelColor
        caption.lineBreakMode = .byTruncatingMiddle
        caption.alignment = .center
        container.addSubview(caption)

        badge.font = .systemFont(ofSize: 9, weight: .semibold)
        badge.textColor = .white
        badge.wantsLayer = true
        badge.layer?.backgroundColor = NSColor.black.withAlphaComponent(0.55).cgColor
        badge.layer?.cornerRadius = 3
        badge.alignment = .center
        badge.isHidden = true
        container.addSubview(badge)

        noteBadge.font = .systemFont(ofSize: 9, weight: .semibold)
        noteBadge.wantsLayer = true
        noteBadge.layer?.backgroundColor = NSColor.black.withAlphaComponent(0.55).cgColor
        noteBadge.layer?.cornerRadius = 3
        noteBadge.alignment = .center
        noteBadge.isHidden = true
        noteBadge.toolTip = String(localized: "Has a note")
        container.addSubview(noteBadge)

        // The tile is one element to VoiceOver (see Accessibility below); its
        // caption and pills would otherwise be read again as loose text, the
        // pills' symbols as nothing at all. The cell, not the field, is what
        // AppKit exposes, so that is what is switched off.
        for field in [caption, badge, noteBadge] {
            field.cell?.setAccessibilityElement(false)
        }
    }

    /// `CGColor`s are resolved values, not dynamic ones: a colour captured in
    /// `loadView` keeps its light-mode value after the appearance flips, and
    /// the accent colour after the user changes it. Re-resolved here, which
    /// AppKit calls for every live cell on either change.
    private func resolveColors() {
        view.effectiveAppearance.performAsCurrentDrawingAppearance {
            groupBackdropLayer.backgroundColor = NSColor.controlAccentColor.withAlphaComponent(0.08).cgColor
            groupRailLayer.backgroundColor = NSColor.controlAccentColor.withAlphaComponent(0.65).cgColor
            placeholderLayer.backgroundColor = NSColor.quaternaryLabelColor.cgColor
            selectionLayer.borderColor = NSColor.controlAccentColor.cgColor
        }
    }

    override func viewDidLayout() {
        super.viewDidLayout()
        let bounds = view.bounds
        let imageArea = NSRect(
            x: 0, y: Self.captionHeight,
            width: bounds.width, height: max(0, bounds.height - Self.captionHeight)
        )

        CATransaction.begin()
        CATransaction.setDisableActions(true)
        if let copyGroup {
            let gutter = GridGeometry.spacing / 2
            let extendLeft: CGFloat = (copyGroup == .middle || copyGroup == .trailing) ? gutter : 2
            let extendRight: CGFloat = {
                switch copyGroup {
                case .leading, .middle: return gutter
                case .trailing: return 2
                }
            }()
            let groupRect = NSRect(
                x: -extendLeft,
                y: -1,
                width: bounds.width + extendLeft + extendRight,
                height: bounds.height + 3
            )
            groupBackdropLayer.frame = groupRect
            groupBackdropLayer.maskedCorners = Self.maskedCorners(for: copyGroup)
            groupBackdropLayer.isHidden = false

            groupRailLayer.frame = NSRect(
                x: groupRect.minX,
                y: groupRect.maxY - 2.5,
                width: groupRect.width,
                height: 2.5
            )
            groupRailLayer.maskedCorners = Self.topMaskedCorners(for: copyGroup)
            groupRailLayer.isHidden = false
        } else {
            groupBackdropLayer.isHidden = true
            groupRailLayer.isHidden = true
        }
        placeholderLayer.frame = imageArea
        thumbnailLayer.frame = imageArea
        selectionLayer.frame = imageArea.insetBy(dx: -1, dy: -1)
        CATransaction.commit()

        caption.frame = NSRect(x: 3, y: 1, width: max(0, bounds.width - 6), height: Self.captionHeight - 3)

        let badgeSize = badge.intrinsicContentSize
        badge.frame = NSRect(
            x: bounds.width - badgeSize.width - 10,
            y: imageArea.minY + 6,
            width: badgeSize.width + 6,
            height: badgeSize.height + 2
        )

        // Opposite corner from the format pill, on the same baseline. Two
        // pills at the same height read as one row of facts about the frame;
        // stacking them would read as one of them being subordinate.
        let noteSize = noteBadge.intrinsicContentSize
        noteBadge.frame = NSRect(
            x: 10,
            y: imageArea.minY + 6,
            width: noteSize.width + 6,
            height: noteSize.height + 2
        )
    }

    // MARK: - Content

    func configure(
        with item: Asset, rating: Rating, pairedRawName: String?, hasNote: Bool, isEdited: Bool = false,
        isImported: Bool = false, copyGroup: GridContents.CopyGroupPosition? = nil,
        provider: ThumbnailProvider, ownerID: TabID
    ) {
        loadTask?.cancel()
        loadTask = nil
        shownID = item.id
        self.copyGroup = copyGroup
        let copyGroupCount: Int? = if case .leading(let count) = copyGroup { count } else { nil }
        accessibilityFacts = AccessibilityFacts(
            item: item, rating: rating, pairedRawName: pairedRawName,
            hasNote: hasNote, isEdited: isEdited, isImported: isImported,
            copyGroupCount: copyGroupCount
        )

        caption.stringValue = Self.caption(for: item, pairedRawName: pairedRawName)
        caption.alphaValue = item.isMissing || isImported ? 0.5 : 1
        // On a card, what is already safe steps back, so what is left to import
        // can be seen at a glance. The marks stay at full strength: the
        // checkmark and the rating are still there to be read.
        let opacity: Float = isImported ? Self.importedOpacity : 1
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        thumbnailLayer.opacity = opacity
        placeholderLayer.opacity = opacity
        CATransaction.commit()

        let content = Self.badge(for: item, isPaired: pairedRawName != nil, copyGroupCount: copyGroupCount)
        badge.attributedStringValue = content ?? NSAttributedString()
        badge.isHidden = content == nil
        // One corner for the user's own marks: the rating, the note and the edit.
        let marks = Self.marks(rating: rating, note: hasNote, edited: isEdited, imported: isImported)
        noteBadge.attributedStringValue = marks ?? NSAttributedString()
        noteBadge.isHidden = marks == nil
        noteBadge.toolTip = hasNote
            ? String(localized: "Has a note")
            : isImported ? String(localized: "Already imported") : nil
        view.needsLayout = true

        if let cached = provider.cached(item.id, for: ownerID) {
            show(cached)
            return
        }

        show(nil)
        loadTask = Task { [weak self] in
            let decoded = await provider.image(for: item, priority: .visibleThumbnail, owner: ownerID)
            guard let self, self.shownID == item.id else { return }
            self.show(decoded)
        }
    }

    override func prepareForReuse() {
        super.prepareForReuse()
        // Reuse is the fast-scroll cancellation path: this withdraws the cell's
        // demand and, if nothing else wants the tile, stops the read.
        loadTask?.cancel()
        loadTask = nil
        shownID = nil
        copyGroup = nil
        accessibilityFacts = nil
        show(nil)
    }

    private static func maskedCorners(for position: GridContents.CopyGroupPosition) -> CACornerMask {
        switch position {
        case .leading: [.layerMinXMinYCorner, .layerMinXMaxYCorner]
        case .middle: []
        case .trailing: [.layerMaxXMinYCorner, .layerMaxXMaxYCorner]
        }
    }

    private static func topMaskedCorners(for position: GridContents.CopyGroupPosition) -> CACornerMask {
        switch position {
        case .leading: [.layerMinXMaxYCorner]
        case .middle: []
        case .trailing: [.layerMaxXMaxYCorner]
        }
    }

    // MARK: - Accessibility

    // The item, not its view, is what `NSCollectionView` lists as its
    // children: by default an unnamed group holding the caption's text, never
    // marked selected (harness-checked 2026-11-10). These are the informal
    // NSAccessibility methods on that element, hence `@objc` without
    // `override`. Selection and the list around the tiles stay the
    // collection view's own.

    @objc func accessibilityRole() -> NSAccessibility.Role? { .image }

    @objc func accessibilityLabel() -> String? {
        guard let facts = accessibilityFacts else { return nil }
        return Self.accessibilityLabel(
            for: facts.item, rating: facts.rating, pairedRawName: facts.pairedRawName,
            hasNote: facts.hasNote, isEdited: facts.isEdited, isImported: facts.isImported,
            copyGroupCount: facts.copyGroupCount
        )
    }

    @objc func isAccessibilitySelected() -> Bool { isSelected }

    /// Opens the viewer on this tile, as a double-click does.
    @objc func accessibilityPerformPress() -> Bool {
        guard let id = shownID, let onAccessibilityOpen else { return false }
        onAccessibilityOpen(id)
        return true
    }

    /// What the tile shows, in words, in the order the eye reads it: the name
    /// under it, the format pill, then the user's own marks. Pure, from the
    /// same values `configure` draws from.
    ///
    /// `P1000001.RW2 + JPG, RAW+JPEG pair, 3 stars, Edited, Has a note`
    static func accessibilityLabel(
        for item: Asset, rating: Rating, pairedRawName: String?,
        hasNote: Bool, isEdited: Bool, isImported: Bool, copyGroupCount: Int? = nil
    ) -> String {
        var parts = [caption(for: item, pairedRawName: pairedRawName)]
        switch item.kind {
        case .video:
            parts.append(String(localized: "Video"))
            if let seconds = item.durationSeconds {
                parts.append(Duration.seconds(Int(seconds.rounded()))
                    .formatted(.units(allowed: [.hours, .minutes, .seconds], width: .wide)))
            }
        case .raw:
            parts.append(String(localized: "RAW"))
        case .photo:
            parts.append(pairedRawName == nil ? String(localized: "Photo") : String(localized: "RAW+JPEG pair"))
        case .companion, .unsupported:
            break
        }
        if let number = item.copyNumber {
            parts.append(String(localized: "Virtual Copy \(number)"))
        } else if let copyGroupCount, copyGroupCount > 1 {
            parts.append(String(localized: "\(copyGroupCount) versions"))
        }
        // Missing, never "offline": see `badge(for:isPaired:)`.
        if item.isMissing { parts.append(String(localized: "Missing")) }
        if rating.isRejected {
            parts.append(String(localized: "Rejected"))
        } else if let stars = rating.stars, stars >= 1 {
            parts.append(String(localized: "\(stars) stars"))
        }
        if isEdited { parts.append(String(localized: "Edited")) }
        if hasNote { parts.append(String(localized: "Has a note")) }
        if isImported { parts.append(String(localized: "Already imported")) }
        if item.isImmichArchived { parts.append(String(localized: "Archived in Immich")) }
        if item.isImmichFavorite { parts.append(String(localized: "Favorite in Immich")) }
        return parts.joined(separator: ", ")
    }

    /// The name under the tile. A pair's tile is its JPEG, but the pair is two
    /// files and the name has to say so: `P1000001.RW2 + JPG`, the same order
    /// as the pill.
    private static func caption(for item: Asset, pairedRawName: String?) -> String {
        pairedRawName.map { "\($0) + \(fileTypeLabel(for: item))" } ?? item.filename
    }

    private func show(_ decoded: DecodedThumbnail?) {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        thumbnailLayer.contents = decoded?.image
        placeholderLayer.isHidden = decoded != nil
        CATransaction.commit()
    }

    private func updateSelection() {
        selectionLayer.isHidden = !isSelected
    }

    /// Every cell gets a badge, and every badge leads with an icon.
    ///
    /// The icon carries the one distinction that has to survive a glance across
    /// a wall of thumbnails — still or moving — because a video's poster frame
    /// is otherwise indistinguishable from a photograph. The text carries what
    /// the file *is*, which is the question the badge existed to answer for RAW
    /// and now answers for everything.
    ///
    /// **Missing, not offline.** `isMissing` means the file was observed gone
    /// while its volume was mounted — someone deleted or moved it. A file on an
    /// unmounted volume is offline and is never marked missing, and calling
    /// this one "offline" would erase the distinction the whole reconciliation
    /// design exists to protect.
    private static func badge(for item: Asset, isPaired: Bool, copyGroupCount: Int? = nil) -> NSAttributedString? {
        var kind = kindBadge(for: item, isPaired: isPaired)
        if let number = item.copyNumber {
            kind = copyBadge(number, kind)
        } else if let copyGroupCount, copyGroupCount > 1 {
            kind = groupLeaderBadge(copyGroupCount, kind)
        }
        guard item.isImmichArchived || item.isImmichFavorite else { return kind }
        return immichBadge(kind, archived: item.isImmichArchived, favorite: item.isImmichFavorite)
    }

    /// What Immich says about the file, ahead of what it is: archived — hidden
    /// from the Immich timeline and shown here anyway, so it has to say so —
    /// and favourite. Glyphs only; at nine points they read faster than words.
    private static func immichBadge(_ kind: NSAttributedString?, archived: Bool, favorite: Bool) -> NSAttributedString {
        let key = "immich\u{1F}\(archived)\u{1F}\(favorite)\u{1F}\(kind?.string ?? "")"
        if let cached = badgeCache[key] { return cached }
        let result = NSMutableAttributedString()
        if archived { result.append(badge(symbol: "archivebox.fill", text: "")) }
        if favorite {
            if result.length > 0 { result.append(NSAttributedString(string: " ")) }
            result.append(badge(symbol: "heart.fill", text: ""))
        }
        if let kind {
            result.append(NSAttributedString(string: "  "))
            result.append(kind)
        }
        if badgeCache.count > 512 { badgeCache.removeAll() }
        badgeCache[key] = result
        return result
    }

    /// A virtual copy says which one it is, ahead of what the file is: it
    /// sits beside its original and the same picture twice in a row otherwise
    /// reads as a duplicate on disk, which it is not.
    private static func copyBadge(_ number: Int, _ kind: NSAttributedString?) -> NSAttributedString {
        let key = "copy\u{1F}\(number)\u{1F}\(kind?.string ?? "")"
        if let cached = badgeCache[key] { return cached }
        let result = NSMutableAttributedString(attributedString: badge(symbol: "square.on.square", text: "\(number)"))
        if let kind {
            result.append(NSAttributedString(string: "  "))
            result.append(kind)
        }
        if badgeCache.count > 512 { badgeCache.removeAll() }
        badgeCache[key] = result
        return result
    }

    /// Marks the original tile at the front of a visible original + virtual
    /// copies family with its total version count.
    private static func groupLeaderBadge(_ count: Int, _ kind: NSAttributedString?) -> NSAttributedString {
        let key = "groupLeader\u{1F}\(count)\u{1F}\(kind?.string ?? "")"
        if let cached = badgeCache[key] { return cached }
        let result = NSMutableAttributedString(attributedString: badge(symbol: "square.on.square.fill", text: "\(count)"))
        if let kind {
            result.append(NSAttributedString(string: "  "))
            result.append(kind)
        }
        if badgeCache.count > 512 { badgeCache.removeAll() }
        badgeCache[key] = result
        return result
    }

    private static func kindBadge(for item: Asset, isPaired: Bool) -> NSAttributedString? {
        if item.isMissing {
            return badge(symbol: "exclamationmark.triangle.fill", text: String(localized: "MISSING"))
        }
        switch item.kind {
        case .video:
            let text = item.durationSeconds.map(Format.duration) ?? String(localized: "VIDEO")
            return badge(symbol: "video.fill", text: text)
        case .raw:
            return badge(symbol: "photo.fill", text: "RAW")
        case .photo:
            // The pair reads as one thing, so it says so — a photographer
            // scanning a card needs to know a frame has a RAW behind it without
            // opening it.
            return badge(symbol: "photo.fill", text: isPaired ? "RAW+JPG" : fileTypeLabel(for: item))
        case .companion, .unsupported:
            return nil
        }
    }

    /// The extension, uppercased, with the spellings that differ from it by one
    /// letter normalised — `.jpeg` and `.jpg` are the same thing and showing
    /// both across one folder looks like a bug.
    private static func fileTypeLabel(for item: Asset) -> String {
        let ext = item.filename.split(separator: ".").last.map(String.init)?.uppercased() ?? ""
        switch ext {
        case "JPEG", "JPE": return "JPG"
        case "TIFF": return "TIF"
        case "HEIF": return "HEIC"
        case "": return String(localized: "IMAGE")
        default: return ext
        }
    }

    /// One attributed string rather than an icon view beside a label: the badge
    /// is laid out from its own `intrinsicContentSize`, and two views would mean
    /// two frames to keep in step on every recycle.
    /// One attributed string per distinct badge, not one per recycle. A flick
    /// scroll configures hundreds of cells a second and the set of badges a
    /// library produces is a few dozen strings — the symbol lookup and the
    /// attachment were the most expensive part of configuring a cell.
    nonisolated(unsafe) private static var badgeCache: [String: NSAttributedString] = [:]

    /// The glyph alone. A note has no short label that is not just the word
    /// "note", and at nine points the pencil reads faster than three letters.
    private static let noteContent = badge(symbol: "square.and.pencil", text: "")
    private static let editContent = badge(symbol: "slider.horizontal.3", text: "")
    private static let noteAndEditContent: NSAttributedString = {
        let both = NSMutableAttributedString(attributedString: editContent)
        both.append(NSAttributedString(string: " "))
        both.append(noteContent)
        return both
    }()

    private static func marks(rating: Rating, note: Bool, edited: Bool, imported: Bool) -> NSAttributedString? {
        let stars = rating.stars ?? 0
        let rated = rating.isRejected || stars >= 1
        let colorLabel = rating.colorLabel
        guard rated || colorLabel != nil || note || edited || imported else { return nil }
        let key = "marks\u{1F}\(rating.isRejected)\u{1F}\(stars)\u{1F}\(colorLabel?.rawValue ?? "")\u{1F}\(note)\u{1F}\(edited)\u{1F}\(imported)"
        if let cached = badgeCache[key] { return cached }

        var parts: [NSAttributedString] = []
        if imported { parts.append(badge(symbol: "checkmark.circle.fill", text: "")) }
        if let colorLabel {
            parts.append(makeBadge(symbol: "circle.fill", text: "", tint: colorLabel.nsColor))
        }
        // A reject has no count, and a rejected frame's old stars are not worth
        // stating. The number is the point: it is how the key press answers.
        if rating.isRejected {
            parts.append(makeBadge(symbol: RatingMark.reject.systemImage, text: "", tint: RatingMark.reject.nsColour))
        } else if stars >= 1 {
            parts.append(makeBadge(symbol: RatingMark.star.systemImage, text: String(stars), tint: RatingMark.star.nsColour))
        }
        switch (note, edited) {
        case (true, true): parts.append(noteAndEditContent)
        case (true, false): parts.append(noteContent)
        case (false, true): parts.append(editContent)
        case (false, false): break
        }

        let result = NSMutableAttributedString()
        for (index, part) in parts.enumerated() {
            if index > 0 { result.append(NSAttributedString(string: "  ")) }
            result.append(part)
        }
        if badgeCache.count > 512 { badgeCache.removeAll() }
        badgeCache[key] = result
        return result
    }

    private static func badge(symbol: String, text: String) -> NSAttributedString {
        let key = symbol + "\u{1F}" + text
        if let cached = badgeCache[key] { return cached }
        let built = makeBadge(symbol: symbol, text: text)
        if badgeCache.count > 512 { badgeCache.removeAll() }
        badgeCache[key] = built
        return built
    }

    /// - Parameter tint: the symbol's own colour, for a mark that means
    ///   something by it. Drawn into the image rather than left to the
    ///   attachment's foreground colour, so nothing downstream can repaint it.
    private static func makeBadge(symbol: String, text: String, tint: NSColor? = nil) -> NSAttributedString {
        let result = NSMutableAttributedString()
        // The macOS 10-point floor: the badge's words ("RAW", "4K") are text,
        // whatever size the badge itself is.
        let font = NSFont.systemFont(ofSize: 10, weight: .semibold)
        if let image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil) {
            var configuration = NSImage.SymbolConfiguration(pointSize: 8, weight: .semibold)
            if let tint {
                configuration = configuration.applying(.init(paletteColors: [tint]))
            }
            let configured = image.withSymbolConfiguration(configuration) ?? image
            configured.isTemplate = tint == nil
            let attachment = NSTextAttachment()
            attachment.image = configured
            let attributed = NSMutableAttributedString(attachment: attachment)
            attributed.addAttribute(
                .foregroundColor, value: NSColor.white,
                range: NSRange(location: 0, length: attributed.length)
            )
            result.append(attributed)
            if !text.isEmpty { result.append(NSAttributedString(string: " ")) }
        }
        result.append(NSAttributedString(string: text, attributes: [
            .font: font,
            .foregroundColor: NSColor.white,
        ]))
        return result
    }
}

/// `NSCollectionViewItem` gets no appearance callback of its own; its view does.
final class AppearanceObservingView: NSView {
    var onAppearanceChange: (() -> Void)?

    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        onAppearanceChange?()
    }
}

enum Format {
    static func duration(_ seconds: Double) -> String {
        let total = Int(seconds.rounded())
        let hours = total / 3600
        let minutes = (total % 3600) / 60
        let secs = total % 60
        if hours > 0 {
            return String(format: "%d:%02d:%02d", hours, minutes, secs)
        }
        return String(format: "%d:%02d", minutes, secs)
    }
}
