import AVFoundation
import CoreImage
import Foundation
import MirumeCore
import MirumeMedia
import Synchronization

// Phase 6a: the develop recipe on video playback.
//
// A clip's composition applies the log correction (when it has one and the
// recipe edits from the corrected picture) and then the recipe, per frame,
// from a recipe box the viewer updates. Playback writes nothing; an explicit
// Export of an edited clip bakes both in (decided 2026-10-11, PLAN.md
// invariant 2). Global tools only: the ones that need neighbouring frames'
// worth of detail work, or a RAW decoder, stay with stills.

extension EditRecipe {
    /// The tools a clip takes: the global look, and framing. Sharpening,
    /// noise reduction, fringe, moiré, lens and keystone are per-still work
    /// (at 4K30 they don't fit a frame's budget), and base characteristics
    /// belong to a RAW decoder a clip doesn't have.
    public static let videoTools: Set<Tool> = [
        .base, .whiteBalance, .exposure, .highDynamicRange, .levels, .curves, .geometry,
        .colorBalance, .colorEditor, .blackAndWhite, .lut, .lookMatch, .clarity, .dehaze, .vignette, .grain,
        .burnEdges,
    ]

    /// This recipe restricted to `videoTools`, and to clarity without
    /// structure (fine detail is the part that doesn't survive a video codec).
    public var videoSubset: EditRecipe {
        var subset = extracting(Self.videoTools)
        if var clarity = subset.clarity {
            clarity.structure = 0
            subset.clarity = clarity
        }
        // Of the base characteristics a clip has only the log interpretation.
        if let base = subset.base {
            var clip = BaseCharacteristics()
            clip.logInterpretation = base.logInterpretation
            subset.base = clip
        }
        return subset.normalized
    }
}

extension EditRecipe.Tool {
    public var isAvailableForVideo: Bool { EditRecipe.videoTools.contains(self) }
}

/// The recipe a playing clip is developed with. The composition's handler
/// reads it on every frame, so a slider change shows on the next frame
/// without rebuilding anything.
public final class VideoRecipeBox: Sendable {
    private struct State: Sendable {
        var recipe: EditRecipe
        var viewerCorrects = true
    }

    private let state: Mutex<State>

    public init(_ recipe: EditRecipe = EditRecipe()) {
        state = Mutex(State(recipe: recipe.videoSubset))
    }

    public var recipe: EditRecipe { state.withLock { $0.recipe } }

    public func set(_ recipe: EditRecipe) {
        let subset = recipe.videoSubset
        state.withLock { $0.recipe = subset }
    }

    /// The viewer's log-correction switch, which `.automatic` follows.
    public func setViewerCorrects(_ corrects: Bool) {
        state.withLock { $0.viewerCorrects = corrects }
    }

    /// Whether a log clip's frames are corrected before the look.
    public var correctsLog: Bool {
        snapshot().correctsLog
    }

    /// Reads the recipe and effective log-correction flag in a single lock
    /// acquisition so per-frame playback sees a consistent pair.
    public func snapshot() -> (recipe: EditRecipe, correctsLog: Bool) {
        state.withLock { state in
            let corrects: Bool = switch state.recipe.base?.logInterpretation ?? .automatic {
            case .automatic: state.viewerCorrects
            case .corrected: true
            case .asRecorded: false
            }
            return (state.recipe, corrects)
        }
    }
}

public enum VideoDevelop {
    /// Shared non-caching context for per-frame video playback: every frame is
    /// a unique pixel buffer, so intermediate caching only churns VRAM.
    public static let videoContext = CIContext(options: [
        .cacheIntermediates: false,
        .workingFormat: CIFormat.RGBAh,
        .name: "mirume.develop.video",
    ])
    /// The size frames are developed at before framing: the clip's natural
    /// (presentation) size, capped on its long edge. `renderSize` follows
    /// from this and the recipe's geometry.
    public static func contentSize(natural: CGSize, maxDimension: CGFloat = LogCorrection.playbackRenderLimit) -> CGSize {
        fit(natural, to: maxDimension)
    }

    /// The composition's render size for a recipe: the framed picture.
    public static func renderSize(content: CGSize, recipe: EditRecipe) -> CGSize {
        let framed = GeometryMath.outputSize(recipe.videoSubset.geometry, input: content)
        return CGSize(width: even(framed.width), height: even(framed.height))
    }

    private static func even(_ value: CGFloat) -> CGFloat { max(2, (value / 2).rounded() * 2) }

    private static func fit(_ size: CGSize, to limit: CGFloat) -> CGSize {
        let longest = max(size.width, size.height)
        guard longest > 0 else { return size }
        let scale = longest > limit ? limit / longest : 1
        return CGSize(width: even(size.width * scale), height: even(size.height * scale))
    }

    /// One frame through the recipe. `frame` is the source image as the
    /// composition hands it over, after any log correction.
    ///
    /// - Parameters:
    ///   - content: the size the picture is developed at (`contentSize`).
    ///   - renderSize: the size of the frame this must return.
    ///   - grainSeed: the frame's own, so film grain moves from frame to
    ///     frame (see `grainSeed(for:)`); 0 draws a still's grain.
    public static func develop(_ frame: CIImage, recipe: EditRecipe, content: CGSize, renderSize: CGSize,
                               grainSeed: Double = 0, engine: DevelopEngine = .init()) -> CIImage {
        guard recipe != EditRecipe() else { return frame }
        var image = frame.transformed(by: .init(translationX: -frame.extent.minX, y: -frame.extent.minY))

        // AVFoundation delivers the source at the composition's render size,
        // which a crop makes a different shape from the clip. Put the
        // picture back in its own proportions before framing it.
        let size = image.extent.size
        if abs(size.width - content.width) > 0.5 || abs(size.height - content.height) > 0.5 {
            image = image.transformed(by: .init(scaleX: content.width / size.width, y: content.height / size.height))
        }

        var developed = engine.render(DevelopSource(stillImage: image), recipe: recipe, scale: 1,
                                      grainSeed: grainSeed, cacheIntermediates: false).image
        let out = developed.extent.size
        if abs(out.width - renderSize.width) > 0.5 || abs(out.height - renderSize.height) > 0.5 {
            developed = developed.transformed(by: .init(scaleX: renderSize.width / out.width,
                                                        y: renderSize.height / out.height))
        }
        return developed.cropped(to: CGRect(origin: .zero, size: renderSize))
    }

    /// A composition that corrects log (when `log` is given) and develops.
    /// Rebuilt when the framing changes (it sets the render size), not for a
    /// slider: those go through `box`.
    public static func composition(
        for asset: AVAsset,
        log: LogCorrection?,
        sourceColorSpace: CGColorSpace? = nil,
        box: VideoRecipeBox,
        maxRenderDimension: CGFloat = LogCorrection.playbackRenderLimit,
        engine: DevelopEngine = .init()
    ) async throws -> AVVideoComposition {
        let natural = try await naturalSize(of: asset)
        let content = contentSize(natural: natural, maxDimension: maxRenderDimension)
        let render = renderSize(content: content, recipe: box.recipe)

        let composition = try await AVMutableVideoComposition.videoComposition(
            with: asset,
            applyingCIFiltersWithHandler: { request in
                var image = request.sourceImage
                // Read per frame in one lock acquisition, so switching between
                // the corrected and as-recorded log needs no rebuild.
                let (recipe, correctsLog) = box.snapshot()
                if let log, correctsLog {
                    image = log.apply(to: image, sourceColorSpace: sourceColorSpace)
                }
                var look = recipe
                look.base = nil
                let developed = develop(image, recipe: look, content: content, renderSize: render,
                                        grainSeed: grainSeed(for: request.compositionTime), engine: engine)
                request.finish(with: developed, context: Self.videoContext)
            }
        )
        // Source colour tags stay as they are: see LogCorrection.videoComposition.
        composition.renderSize = render
        return composition
    }

    /// A frame's grain seed from its presentation time: milliseconds, plus
    /// one so the very first frame is not the still's seed. The same time
    /// gives the same grain (paused, scrubbed, exported).
    public static func grainSeed(for time: CMTime) -> Double {
        let seconds = CMTimeGetSeconds(time)
        guard seconds.isFinite else { return 1 }
        return (seconds * 1000).rounded() + 1
    }

    /// The clip's presentation size: natural size with its rotation applied.
    public static func naturalSize(of asset: AVAsset) async throws -> CGSize {
        guard let track = try await asset.loadTracks(withMediaType: .video).first else { return .zero }
        let (size, transform) = try await track.load(.naturalSize, .preferredTransform)
        let rect = CGRect(origin: .zero, size: size).applying(transform)
        return CGSize(width: abs(rect.width), height: abs(rect.height))
    }
}
