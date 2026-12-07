import CoreImage
import Foundation
import MirumeCore
import MirumeDevelop

/// The developed proxy as numbers, for the readout under the pointer: kept
/// for the edit it was made from, so moving the pointer costs an array read
/// and a new render happens only when the recipe or the picture changes.
/// See `DevelopModel.samplePointer` for why it is never one pixel at a time.
nonisolated final class PointerProxy: @unchecked Sendable {
    static let shared = PointerProxy()

    struct Bitmap: Sendable {
        var width: Int
        var height: Int
        /// RGBA, display-encoded, rows as Core Image renders them.
        var pixels: [Float]
    }

    private let lock = NSLock()
    private let engine = DevelopEngine(luts: LUTCatalog.shared)
    private static let renderContext = CIContext(options: [
        .cacheIntermediates: false,
        .workingFormat: CIFormat.RGBAh,
        .name: "mirume.develop.pointer",
    ])
    private var key: (source: UInt64, recipe: EditRecipe)?
    private var held: Bitmap?

    func bitmap(source: DevelopSource, recipe: EditRecipe, context: CIContext) -> Bitmap? {
        let id = source.instanceID
        lock.lock()
        if let key, key.source == id, key.recipe == recipe, let held {
            lock.unlock()
            return held
        }
        lock.unlock()
        guard let proxy = engine.renderProxy(source, recipe: recipe, context: Self.renderContext),
              let encoded = KernelLibrary.shared.histogramEncode.apply(extent: proxy.image.extent, arguments: [proxy.image])
        else { return nil }
        let extent = proxy.image.extent.integral
        let width = Int(extent.width), height = Int(extent.height)
        guard width > 0, height > 0, width * height <= 4_000_000 else { return nil }
        var pixels = [Float](repeating: 0, count: width * height * 4)
        pixels.withUnsafeMutableBytes { buffer in
            guard let base = buffer.baseAddress else { return }
            Self.renderContext.render(encoded, toBitmap: base, rowBytes: width * 16, bounds: extent, format: .RGBAf, colorSpace: nil)
        }
        let made = Bitmap(width: width, height: height, pixels: pixels)
        // A proxy that still carries an earlier white balance is shown but
        // not kept: the next move asks again.
        if proxy.isCurrent {
            lock.lock()
            key = (id, recipe)
            held = made
            lock.unlock()
        }
        return made
    }
}
