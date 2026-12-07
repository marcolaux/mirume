import CoreImage
import Foundation

/// How the develop canvas shows edited and original side by side.
public enum CompareMode: Sendable, Hashable {
    /// Single edited image, no compare.
    case off
    /// Original left, edited right, the document's width doubled.
    case split
    /// Original left of a draggable divider, composited over the edited image.
    case wipe
}

/// The before/after composite for compare modes.
///
/// Everything here happens in **document space**, before any viewport
/// transform: the caller composites the result into its own view transform, so
/// zoom, pan and `follow()` keep working and the divider stays glued to the
/// picture instead of the window. All geometry is Core Image's own — origin
/// bottom-left, y up — and nothing here flips it, because the canvas below
/// already speaks that dialect.
///
/// The composite uses only `transformed`, `cropped(to:)` and
/// `composited(over:)`: no CIFilter chains, no Metal kernels, no context.
/// Renders for tiles and exports never ask for compare state, so the
/// compositor runs at most once per viewer frame and its work is pure
/// geometry — the expensive half of compare lives in the canvas's snapshot,
/// not here.
public enum CompareCompositor {
    /// The document size for a compare mode: the edited extent's size, doubled
    /// in width for split. Split needs the extra room so the edited image can
    /// be translated right of the original without leaving the document.
    public static func documentSize(editedExtent: CGSize, mode: CompareMode) -> CGSize {
        switch mode {
        case .off, .wipe:
            return editedExtent
        case .split:
            return CGSize(width: editedExtent.width * 2, height: editedExtent.height)
        }
    }

    /// The compare composite, in document space.
    ///
    /// `divider` is a fraction of the edited extent's width, clamped to
    /// `0...1`: 0 shows all edited, 1 all original.
    public static func composite(edited: CIImage, original: CIImage,
                                 mode: CompareMode, divider: Double) -> CIImage {
        switch mode {
        case .off:
            return edited

        case .wipe:
            let extent = edited.extent
            let fitted = fitted(original: original, onto: extent)
            let cut = extent.minX + divider.clampedToUnit * extent.width
            if cut <= extent.minX { return edited }
            if cut >= extent.maxX { return fitted.composited(over: edited) }
            let strip = fitted.cropped(to: CGRect(x: extent.minX, y: extent.minY,
                                                  width: cut - extent.minX, height: extent.height))
            return strip.composited(over: edited)

        case .split:
            let extent = edited.extent
            let fitted = fitted(original: original, onto: extent)
            let shifted = edited.transformed(by: CGAffineTransform(translationX: extent.width, y: 0))
            return fitted.composited(over: shifted)
        }
    }

    /// Fits the original onto the edited extent — uniform scale, centered.
    ///
    /// Why it exists: keystone changes the *edited* extent but not the
    /// original snapshot's — the snapshot is a plain render of the
    /// un-keystoned picture. Scaling it onto the edited extent keeps the two
    /// halves the same physical size on screen. The honest thing, not the
    /// pretty one: the original is *never* keystone'd itself, because
    /// keystoneing it would misrepresent what the file actually looked like
    /// before the edit. Content may therefore shift across the divider with
    /// keystone on — that is the documented, intended behaviour.
    ///
    /// Public for the canvas's wipe path: it renders the original's half
    /// alone (see `covers`), so it needs the fitted image in its own right.
    public static func fitted(original: CIImage, onto extent: CGRect) -> CIImage {
        let source = original.extent
        guard source.width > 0, source.height > 0, extent.width > 0, extent.height > 0 else {
            return original
        }
        let scale = min(extent.width / source.width, extent.height / source.height)
        // Scale happens about the origin, so the translated centre of the
        // scaled original is what needs to land on the extent's centre.
        let dx = extent.midX - source.midX * scale
        let dy = extent.midY - source.midY * scale
        return original.transformed(by: CGAffineTransform(translationX: dx, y: dy)
            .scaledBy(x: scale, y: scale))
    }

    /// Whether the fitted original covers the edited extent outright — same
    /// aspect, the ordinary case. The wipe's fast path then draws the
    /// original's half alone; when it does not cover (keystone changed the
    /// edited extent's aspect), the edited picture must stay underneath to
    /// fill the letterbox bars.
    public static func covers(fitted: CIImage, extent: CGRect) -> Bool {
        let f = fitted.extent
        return f.minX <= extent.minX + 1 && f.maxX >= extent.maxX - 1
            && f.minY <= extent.minY + 1 && f.maxY >= extent.maxY - 1
    }
}

private extension Double {
    /// `divider` comes from a slider and a persisted setting; neither is
    /// trusted to stay in range on its own.
    var clampedToUnit: Double {
        min(max(self, 0), 1)
    }
}