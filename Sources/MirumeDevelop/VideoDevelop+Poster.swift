import AVFoundation
import Foundation
import MirumeCore
import MirumeMedia

extension VideoDevelop {
    /// A clip's poster frame as the viewer would show it with `recipe`: the
    /// log correction its interpretation calls for, then the look and the
    /// framing, through the very composition playback uses. For the edited
    /// grid tile, so a clip's tile and its player agree.
    ///
    /// - Parameters:
    ///   - log: the clip's log correction, nil for a clip that has none.
    ///   - tier: the tile's size; the composition renders no larger than it.
    public static func editedPoster(
        for asset: AVURLAsset,
        url: URL,
        recipe: EditRecipe,
        log: LogCorrection?,
        tier: ThumbnailTier,
        luts: (any LUTResolving)? = nil
    ) async throws -> ThumbnailImage {
        // The viewer's own log switch is not the grid's business: a tile shows
        // the clip's treatment, as the unedited tile does.
        let box = VideoRecipeBox(recipe)
        box.setViewerCorrects(true)
        let composition = try await composition(
            for: asset, log: log, box: box, maxRenderDimension: CGFloat(tier.maxPixelSize),
            engine: DevelopEngine(luts: luts))
        return try await VideoThumbnailer().thumbnail(
            for: asset, url: url, tier: tier, videoComposition: composition)
    }
}

extension EncodedRender {
    /// An encoded tile from elsewhere (a clip's poster frame), for the same
    /// store path a developed still's tile takes.
    public init(encoded data: Data, pixelWidth: Int, pixelHeight: Int) {
        self.data = data
        self.pixelWidth = pixelWidth
        self.pixelHeight = pixelHeight
    }
}
