@preconcurrency import AVFoundation
import Foundation
import MirumeCore
import MirumeMedia

/// Exports an edited clip as a new movie: the clip's recipe, and its log
/// correction as the recipe says (`LogInterpretation`), baked in at full
/// resolution, audio passed through.
///
/// Only on the user's explicit Export (decided 2026-10-11; PLAN.md invariant
/// 2 and the write inventory). Playback never writes, and drag-out still
/// hands over the untouched original. The caller chooses where the file
/// lands; this writes exactly the URL it is given, which must not exist.
public enum VideoExporter {
    public enum Format: String, Sendable, Hashable, Codable, CaseIterable {
        /// HEVC, the export session's highest quality.
        case hevc
        /// Apple ProRes 422, for further grading.
        case prores422

        var preset: String {
            switch self {
            case .hevc: AVAssetExportPresetHEVCHighestQuality
            case .prores422: AVAssetExportPresetAppleProRes422LPCM
            }
        }
    }

    public enum ExportError: Error {
        case unsupported
        case failed(String)
    }

    /// The largest frame an export develops at, on its long edge. Above the
    /// playback cap: an export is the full picture.
    public static let maxRenderDimension: CGFloat = 8192

    /// - Parameters:
    ///   - log: the clip's correction, if it is log footage.
    ///   - viewerCorrects: the viewer's log switch, which `.automatic` follows.
    ///   - size: the export's size rule, applied to the framed picture as a
    ///     still's is. A clip is never enlarged.
    ///   - metadata: what of the clip's own metadata the file carries. Left
    ///     to itself the export session copies all of it, location included.
    ///   - luts: the recipe's looks; without them its LUT stack is skipped.
    ///
    /// Cancelling the calling task stops the encode and throws
    /// `CancellationError`; the caller removes whatever reached `output`.
    public static func export(_ source: URL, recipe: EditRecipe, log: LogCorrection?, viewerCorrects: Bool,
                              format: Format, size: ExportOptions.Size = .original,
                              metadata: ExportOptions.Metadata = .all,
                              luts: (any LUTResolving)? = nil, to output: URL) async throws {
        let asset = AVURLAsset(url: source)
        let box = VideoRecipeBox(recipe)
        box.setViewerCorrects(viewerCorrects)
        let natural = try await VideoDevelop.naturalSize(of: asset)
        let composition = try await VideoDevelop.composition(
            for: asset, log: log, box: box,
            maxRenderDimension: renderLimit(natural: natural, recipe: recipe, size: size),
            engine: DevelopEngine(luts: luts))
        guard let session = AVAssetExportSession(asset: asset, presetName: format.preset) else {
            throw ExportError.unsupported
        }
        session.videoComposition = composition
        switch metadata {
        case .all:
            break
        case .noGPS:
            session.metadata = withoutLocation(try await asset.load(.metadata))
        case .none:
            // An empty list is taken as "not set" and copies everything
            // (tested 2026-11-16); a list of one replaces the clip's own.
            session.metadata = [softwareItem]
        }
        try Task.checkCancellation()
        do {
            // The async export ends the session when the task is cancelled
            // (`cancelExport` is deprecated for exactly that).
            try await session.export(to: output, as: .mov)
        } catch {
            if Task.isCancelled { throw CancellationError() }
            throw ExportError.failed(error.localizedDescription)
        }
    }

    /// The long edge the clip's content is developed at, so that its framed
    /// picture comes out at the size `size` asks for: the composition fits
    /// the clip's natural size to this before the recipe frames it, and a
    /// crop scales with it.
    public static func renderLimit(natural: CGSize, recipe: EditRecipe, size: ExportOptions.Size) -> CGFloat {
        let long = max(natural.width, natural.height)
        guard long > 0 else { return maxRenderDimension }
        let framed = GeometryMath.outputSize(recipe.videoSubset.geometry, input: natural)
        let scale = ExportRenderer.scale(for: framed, size, dontEnlarge: true)
        return min(maxRenderDimension, (long * scale).rounded())
    }

    /// The one item a clip exported with no metadata carries: which program
    /// wrote it, nothing about the clip or where it was made.
    static var softwareItem: AVMetadataItem {
        let item = AVMutableMetadataItem()
        item.identifier = .quickTimeMetadataSoftware
        item.value = "Mirume" as NSString
        item.dataType = kCMMetadataBaseDataType_UTF8 as String
        return item
    }

    /// Every item but the ones that say where the clip was made: QuickTime's
    /// ISO 6709 location and its companions, the user-data `©xyz`, and the
    /// common location key.
    static func withoutLocation(_ items: [AVMetadataItem]) -> [AVMetadataItem] {
        items.filter { item in
            if item.commonKey == .commonKeyLocation { return false }
            let identifier = item.identifier?.rawValue.lowercased() ?? ""
            return !identifier.contains("location") && !identifier.contains("%a9xyz") && !identifier.contains("©xyz")
        }
    }
}
