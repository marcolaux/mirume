import AppKit

/// The cursors the mask overlay shows over a gradient's zones, where AppKit
/// has none: a two-headed arrow along the direction a grab moves, and a
/// turning arrow for rotation. Drawn once from SF Symbols, white on a dark
/// halo so they read over any picture, and cached (the resize arrow per 15°
/// of direction, which is as fine as a pointer needs).
@MainActor
enum MaskCursors {
    static let rotate: NSCursor = make("arrow.trianglehead.2.clockwise.rotate.90", angle: 0)

    /// The resize arrow pointing along `angle` (radians, view space).
    static func resize(angle: Double) -> NSCursor {
        let step = 15.0 * .pi / 180
        // The arrow is symmetric: direction and its opposite are one cursor.
        var bucket = Int((angle / step).rounded())
        bucket = ((bucket % 12) + 12) % 12
        if let hit = resizeCache[bucket] { return hit }
        let cursor = make("arrow.left.and.right", angle: Double(bucket) * step)
        resizeCache[bucket] = cursor
        return cursor
    }

    private static var resizeCache: [Int: NSCursor] = [:]

    private static let size: CGFloat = 24

    private static func make(_ symbol: String, angle: Double) -> NSCursor {
        let configuration = NSImage.SymbolConfiguration(pointSize: 15, weight: .bold)
        guard let glyph = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)?
            .withSymbolConfiguration(configuration) else {
            return .crosshair
        }
        let canvas = NSRect(x: 0, y: 0, width: size, height: size)
        let image = NSImage(size: canvas.size, flipped: false) { rect in
            guard let ctx = NSGraphicsContext.current?.cgContext else { return false }
            ctx.translateBy(x: rect.midX, y: rect.midY)
            ctx.rotate(by: angle)
            let glyphRect = NSRect(x: -glyph.size.width / 2, y: -glyph.size.height / 2,
                                   width: glyph.size.width, height: glyph.size.height)
            // The halo: the glyph's shape in black, blurred a little.
            ctx.saveGState()
            ctx.setShadow(offset: .zero, blur: 2, color: NSColor.black.withAlphaComponent(0.9).cgColor)
            white(glyph).draw(in: glyphRect)
            ctx.restoreGState()
            white(glyph).draw(in: glyphRect)
            return true
        }
        return NSCursor(image: image, hotSpot: NSPoint(x: size / 2, y: size / 2))
    }

    /// The template glyph filled white.
    private static func white(_ glyph: NSImage) -> NSImage {
        NSImage(size: glyph.size, flipped: false) { rect in
            glyph.draw(in: rect)
            NSColor.white.set()
            rect.fill(using: .sourceAtop)
            return true
        }
    }
}
