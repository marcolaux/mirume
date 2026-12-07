import CoreGraphics
import CoreImage
import Foundation
import MirumeCore
import MirumeDevelop
import Synchronization

/// Develops grid-tile previews while a photo is edited from the grid, where
/// there is no canvas: each change renders the picture at tile size, plus the
/// histogram, and hands both back. The grid follows the sliders the way the
/// viewer's canvas does.
///
/// Latest-wins like `DevelopRenderWorker`: a drag posts every tick, and only
/// the newest request is ever rendered.
nonisolated final class DevelopTileWorker: Sendable {
    struct Job: Sendable {
        let source: DevelopSource
        let recipe: EditRecipe
        let generation: Int
    }

    struct Result: @unchecked Sendable {
        let generation: Int
        /// Nil when the recipe changes nothing: the stored tile is right.
        let image: CGImage?
        let histogram: Histogram?
        /// False while the histogram's proxy is still being made, or still
        /// carries an earlier white balance: ask again shortly.
        let isHistogramCurrent: Bool
    }

    private let queue = DispatchQueue(label: "mirume.develop.tile", qos: .userInitiated)
    private let mailbox = Mutex<(pending: Job?, draining: Bool)>((nil, false))
    /// The shared catalog, as the canvas: these tiles show the recipe, so a
    /// LUT must look here as it looks there.
    private let engine = DevelopEngine(luts: LUTCatalog.shared)
    private let longEdge: Int
    private let onRendered: @Sendable (Result) -> Void

    private static let sRGB = CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB()

    init(longEdge: Int, onRendered: @escaping @Sendable (Result) -> Void) {
        self.longEdge = longEdge
        self.onRendered = onRendered
    }

    func submit(_ job: Job) {
        let start = mailbox.withLock { box -> Bool in
            box.pending = job
            guard !box.draining else { return false }
            box.draining = true
            return true
        }
        if start { queue.async { [self] in drain() } }
    }

    private func drain() {
        while let job = mailbox.withLock({ box -> Job? in
            let next = box.pending
            box.pending = nil
            if next == nil { box.draining = false }
            return next
        }) {
            render(job)
        }
    }

    private func render(_ job: Job) {
        // The interactive context: its cached demosaic is what makes a tick
        // cheap, and with the viewer closed nothing else is using it.
        guard let context = DevelopRenderWorker.context else { return }
        let start = ContinuousClock.now
        var tile: CGImage?
        if !job.recipe.isIdentity, let image = tileImage(job) {
            tile = context.createCGImage(image, from: image.extent, format: .RGBA8, colorSpace: Self.sRGB)
        }
        let proxy = engine.renderProxy(job.source, recipe: job.recipe, context: context)
        let histogram = proxy.flatMap { HistogramProbe(context: context).measure($0.image) }
        Trace.note("develop tile gen=\(job.generation) ms=\(String(format: "%.1f", (ContinuousClock.now - start).milliseconds))")
        onRendered(Result(generation: job.generation, image: tile, histogram: histogram,
                          isHistogramCurrent: proxy?.isCurrent == true))
    }

    /// The developed picture with its long edge at `longEdge`, as the grid
    /// tile it stands in for.
    private func tileImage(_ job: Job) -> CIImage? {
        let output = GeometryMath.outputSize(job.recipe.normalized.geometry, input: job.source.orientedSize)
        let long = max(output.width, output.height)
        guard long > 0 else { return nil }
        let scale = min(Double(longEdge) / Double(long), 1)
        let developed = engine.render(job.source, recipe: job.recipe, scale: scale)
        var image = developed.image
        let remainder = scale / developed.scale
        if remainder < 0.999 {
            image = image.transformed(by: CGAffineTransform(scaleX: remainder, y: remainder))
        }
        return image.cropped(to: image.extent.integral)
    }
}
