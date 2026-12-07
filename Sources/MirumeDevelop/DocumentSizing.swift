import CoreGraphics

/// The one rule that sizes the viewer's document view: where the size comes
/// from, and when the decoded preview's shape may overrule it.
///
/// The viewer's document is sized by `ZoomableMediaView.update`, which prefers
/// the size it is handed over the preview's own pixels. Two sources hand it
/// one:
///
/// - the develop document — already oriented (`DevelopSource.orientedSize`
///   applies the EXIF turn) and legitimately *reshaped* by the edit: a crop
///   reframes it, split compare doubles its width. The preview underneath is
///   still the single, uncropped picture, so the two disagree on shape by
///   design. Its portrait-ness is therefore not evidence against the document.
///   Until 2026-10-13 the viewer transposed it anyway: a 2:3 portrait
///   (4024×6048) in split compare produced a landscape document (8048×6048)
///   against a portrait preview, and the "quarter-turned metadata" defence
///   swapped it to 6048×8048 — the pair drawn at ≈0.76× the chrome's layout,
///   bottom-anchored, while the chrome drew over where the document *should*
///   have been.
/// - plain metadata — the media's own dimensions, which a quarter-turned
///   decode can contradict: the metadata can record the sensor where the
///   picture is turned. The preview is what is actually drawn, so there the
///   shape defence stands: a portrait/landscape disagreement transposes the
///   document rather than stretching the photograph.
public enum DocumentSizing {
    /// The document's size, following the viewer's preference order: the size
    /// handed in, then the preview's, then the last known media size, then the
    /// assumption — with the shape defence applied only in the metadata case.
    ///
    /// - Parameters:
    ///   - natural: the size handed in — the develop document's, or metadata's.
    ///   - preview: the decoded preview's size, what is actually drawn.
    ///   - naturalIsAuthoritative: `natural` came from the develop document,
    ///     already oriented and possibly reshaped by the edit. Never
    ///     second-guessed against `preview`.
    ///   - mediaSize: the document's last known size, before anything was
    ///     handed in.
    ///   - assumedSize: what to assume when nothing is known at all.
    public static func resolve(
        natural: CGSize?,
        preview: CGSize?,
        naturalIsAuthoritative: Bool,
        mediaSize: CGSize,
        assumedSize: CGSize
    ) -> CGSize {
        // Metadata is the better answer for *scale* — a clip's poster frame is
        // a thumbnail, and sizing the document to it would make "100%" mean
        // 100% of the preview. The preview is the better answer for *shape*,
        // and wins where they disagree — but only over metadata.
        var size = natural ?? preview ?? (mediaSize == .zero ? assumedSize : mediaSize)
        if !naturalIsAuthoritative, let preview, preview.width > 0, preview.height > 0 {
            let drawnIsPortrait = preview.height > preview.width
            if (size.height > size.width) != drawnIsPortrait {
                size = CGSize(width: size.height, height: size.width)
            }
        }
        return size
    }
}