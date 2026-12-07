import CoreGraphics
import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation
import MirumeCore
import Synchronization
import Vision

/// AI masks (subject, people, select) for the pictures being developed.
///
/// Vision is asynchronous and the engine's graph building is not, so the two
/// meet here: the app asks for a layer's AI masks to be `prepare`d when a
/// component appears or its seeds change, then re-renders; the engine reads
/// `mask(for:shape:)` synchronously and treats a mask not ready yet as empty.
///
/// Masks are computed on a ≤ 1024 px render of the oriented, lens-corrected
/// frame (the space mask coordinates live in), returned at that frame's
/// scale-1 size, and refined to full resolution by the engine against the
/// picture. Kept per source object: a picture opened again computes again.
public final class AIMaskStore: Sendable {
    public static let shared = AIMaskStore()

    struct Key: Hashable {
        let source: UInt64
        let shape: EditRecipe.MaskShape
        let lens: EditRecipe.LensCorrection?
    }

    private let masks = Mutex<[Key: Entry]>([:])
    /// How the last attempt at each shape ended, for the panel to say so:
    /// a mask that selects nothing and a request that threw both leave the
    /// picture unchanged, and silence there reads as a dead button.
    private let outcomes = Mutex<[Key: Outcome]>([:])
    /// Shapes being computed right now: a second `prepare` for the same
    /// shape (another click while Vision is still at the first) waits for
    /// the next call rather than running the same request twice.
    private let inFlight = Mutex<Set<Key>>([])

    public enum Outcome: Sendable, Equatable {
        /// A mask with something in it.
        case ready
        /// Vision answered, and found nothing to select.
        case empty
        /// Vision could not answer; the reason, for the panel.
        case failed(String)
    }

    private struct Entry {
        let image: CIImage
        /// Where the mask is more than ~2%, normalised, origin top-left,
        /// grown a little; `.zero` for a mask that selects nothing.
        let box: CGRect
        var lastUse: Int
    }

    /// A few pictures' worth: each mask is a small single-channel image.
    private static let capacity = 24
    static let proxyLongEdge = 1024.0

    public init() {}

    /// The mask for an AI shape, at the oriented frame's scale-1 size (origin
    /// zero, white selected), or nil while it is not ready.
    public func mask(for source: DevelopSource, shape: EditRecipe.MaskShape, lens: EditRecipe.LensCorrection?) -> CIImage? {
        let key = Key(source: source.instanceID, shape: shape, lens: lens)
        return masks.withLock { masks in
            guard var entry = masks[key] else { return nil }
            entry.lastUse = (masks.values.map(\.lastUse).max() ?? 0) + 1
            masks[key] = entry
            return entry.image
        }
    }

    /// A box (normalised, origin top-left) outside which the mask is
    /// certainly empty, computed once when the mask was stored. `.zero` for a
    /// mask not ready yet or selecting nothing: the engine treats both as
    /// black, so a layer on it has nothing to do.
    public func bounds(for source: DevelopSource, shape: EditRecipe.MaskShape, lens: EditRecipe.LensCorrection?) -> CGRect {
        let key = Key(source: source.instanceID, shape: shape, lens: lens)
        return masks.withLock { $0[key]?.box } ?? .zero
    }

    /// How the last attempt at a shape ended; nil while none has finished
    /// (not asked yet, or still running).
    public func outcome(for source: DevelopSource, shape: EditRecipe.MaskShape, lens: EditRecipe.LensCorrection?) -> Outcome? {
        outcomes.withLock { $0[Key(source: source.instanceID, shape: shape, lens: lens)] }
    }

    /// Computes the AI masks of `recipe`'s layers that are missing. Returns
    /// true if any attempt finished, with a mask or without (so the caller
    /// renders again, and the panel can say what happened).
    public func prepare(for source: DevelopSource, recipe: EditRecipe) async -> Bool {
        let lens = recipe.normalized.lens
        let shapes = Set((recipe.layers ?? []).flatMap { $0.mask.components.map(\.shape) }.filter(\.isAI))
        let missing = shapes.filter { mask(for: source, shape: $0, lens: lens) == nil }
        guard !missing.isEmpty, let proxy = Self.proxy(source, lens: lens) else { return false }
        var finished = false
        for shape in missing {
            // A selection with no seed points yet is not an attempt.
            if case .select(let selection) = shape, selection.include.isEmpty { continue }
            let key = Key(source: source.instanceID, shape: shape, lens: lens)
            guard inFlight.withLock({ $0.insert(key).inserted }) else { continue }
            defer { inFlight.withLock { _ = $0.remove(key) } }
            do {
                if let small = try await Self.compute(shape, in: proxy) {
                    let box = store(small, source: source, shape: shape, lens: lens)
                    outcomes.withLock { $0[key] = box.isEmpty ? .empty : .ready }
                } else {
                    outcomes.withLock { $0[key] = .empty }
                }
            } catch {
                outcomes.withLock { $0[key] = .failed(error.localizedDescription) }
            }
            finished = true
        }
        return finished
    }

    /// The bounding box of where a (small, single-channel) mask exceeds
    /// ~2%, grown by a few of its own pixels, normalised with the origin at
    /// the top left. `.zero` when it selects nothing.
    static func box(of mask: CIImage, threshold: UInt8 = 5, grow: Int = 4) -> CGRect {
        let extent = mask.extent.integral
        let (w, h) = (Int(extent.width), Int(extent.height))
        guard w > 0, h > 0 else { return .zero }
        var pixels = [UInt8](repeating: 0, count: w * h)
        pixels.withUnsafeMutableBytes { buffer in
            if let base = buffer.baseAddress {
                DevelopEngine.encodeContext.render(mask, toBitmap: base, rowBytes: w, bounds: extent,
                                                   format: .R8, colorSpace: nil)
            }
        }
        var (x0, y0, x1, y1) = (w, h, -1, -1)
        for y in 0..<h {
            for x in 0..<w where pixels[y * w + x] > threshold {
                x0 = min(x0, x); x1 = max(x1, x)
                y0 = min(y0, y); y1 = max(y1, y)
            }
        }
        guard x1 >= 0 else { return .zero }
        // Row 0 is the top of the image.
        let left = max(x0 - grow, 0), top = max(y0 - grow, 0)
        let right = min(x1 + 1 + grow, w), bottom = min(y1 + 1 + grow, h)
        return CGRect(x: Double(left) / Double(w), y: Double(top) / Double(h),
                      width: Double(right - left) / Double(w), height: Double(bottom - top) / Double(h))
    }

    /// Keeps a computed mask (at its own, small size) for a shape: scaled to
    /// the frame, with its bounding box taken once and returned.
    @discardableResult
    func store(_ small: CIImage, source: DevelopSource, shape: EditRecipe.MaskShape,
               lens: EditRecipe.LensCorrection?) -> CGRect {
        let full = Self.scaled(small, to: source.orientedSize)
        let box = Self.box(of: small)
        let key = Key(source: source.instanceID, shape: shape, lens: lens)
        masks.withLock { masks in
            let stamp = (masks.values.map(\.lastUse).max() ?? 0) + 1
            masks[key] = Entry(image: full, box: box, lastUse: stamp)
            while masks.count > Self.capacity,
                  let oldest = masks.min(by: { $0.value.lastUse < $1.value.lastUse })?.key {
                masks[oldest] = nil
            }
        }
        return box
    }

    // MARK: - Vision

    private struct ProxyKey: Hashable, Sendable {
        let source: UInt64
        let lens: EditRecipe.LensCorrection?
    }

    private struct ProxyEntry: @unchecked Sendable {
        let image: CGImage
        var lastUse: UInt64
    }

    private struct ProxyCacheState: Sendable {
        var entries: [ProxyKey: ProxyEntry] = [:]
        var clock: UInt64 = 0
    }

    /// Small LRU cache of ≤ 1024 px Vision proxies shared between `AIMaskStore`
    /// and `FaceMaskStore`, so subject, people, select and face detection on
    /// the same photo render the proxy once.
    private static let proxyCacheCapacity = 4
    private static let proxyCache = Mutex(ProxyCacheState())

    /// The oriented, lens-corrected frame, small: what masks are computed on.
    static func proxy(_ source: DevelopSource, lens: EditRecipe.LensCorrection?) -> CGImage? {
        let key = ProxyKey(source: source.instanceID, lens: lens)
        if let hit = proxyCache.withLock({ state -> CGImage? in
            guard var entry = state.entries[key] else { return nil }
            state.clock &+= 1
            entry.lastUse = state.clock
            state.entries[key] = entry
            return entry.image
        }) {
            return hit
        }
        let long = max(source.orientedSize.width, source.orientedSize.height)
        guard long > 0 else { return nil }
        var recipe = EditRecipe()
        recipe.lens = lens
        let developed = DevelopEngine().render(source, recipe: recipe, scale: min(proxyLongEdge / Double(long), 1),
                                               cacheIntermediates: false, preferLoadedScale: true)
        guard let cg = DevelopEngine.encodeContext.createCGImage(
            developed.image, from: developed.image.extent, format: .RGBA8,
            colorSpace: CGColorSpace(name: CGColorSpace.sRGB))
        else { return nil }
        return proxyCache.withLock { state in
            state.clock &+= 1
            if var existing = state.entries[key] {
                existing.lastUse = state.clock
                state.entries[key] = existing
                return existing.image
            }
            state.entries[key] = ProxyEntry(image: cg, lastUse: state.clock)
            while state.entries.count > proxyCacheCapacity,
                  let oldest = state.entries.min(by: { $0.value.lastUse < $1.value.lastUse })?.key {
                state.entries[oldest] = nil
            }
            return cg
        }
    }

    static func compute(_ shape: EditRecipe.MaskShape, in image: CGImage) async throws -> CIImage? {
        switch shape {
        case .subject:
            guard let observation = try await GenerateForegroundInstanceMaskRequest().perform(on: image) else { return nil }
            return CIImage(cvPixelBuffer: try observation.generateMask(for: observation.allInstances))
        case .people:
            guard let observation = try await GeneratePersonInstanceMaskRequest().perform(on: image) else { return nil }
            return CIImage(cvPixelBuffer: try observation.generateMask(for: observation.allInstances))
        case .select(let selection):
            guard let first = selection.include.first else { return nil }
            let request = GenerateIterativeSegmentationRequest(seedPoint: visionPoint(first))
            for point in selection.include.dropFirst() { try request.addIncludedPoint(visionPoint(point)) }
            for point in selection.exclude { try request.addExcludedPoint(visionPoint(point)) }
            request.qualityLevel = .accurate
            try await ensureSegmentationAssets(request)
            guard let observation = try await request.perform(on: image) else { return nil }
            return CIImage(cgImage: try observation.cgImage)
        default:
            return nil
        }
    }

    /// The segmentation model downloads once, and every caller waits on
    /// that one download. Two concurrent `downloadAssets()` calls trap
    /// inside Foundation's ProgressManager (macOS 27.0.1, 2026-11-05: a
    /// second AI Select click during the first download crashed the app).
    private static let assetDownload = Mutex<Task<Void, any Error>?>(nil)
    private static let downloading = Mutex<Bool>(false)

    /// Whether the segmentation model is being fetched right now: the
    /// first AI selection on a Mac waits on that, not on Vision, and on a
    /// slow link for a long time. The panel says which.
    public static var isDownloadingAssets: Bool { downloading.withLock { $0 } }

    /// A download the system already runs (an earlier launch asked, or
    /// another app did) is left alone and waited for: every call to
    /// `downloadAssets()` re-registers the system task, which cancels its
    /// connection and starts from zero bytes (seen in nsurlsessiond's log,
    /// 2026-11-05). Only a model the system is not fetching is asked for.
    static func ensureSegmentationAssets(_ request: GenerateIterativeSegmentationRequest) async throws {
        let started = ContinuousClock.now
        while true {
            switch await request.assetStatus {
            case .ready:
                return
            case .error(let error):
                throw error
            case .downloading:
                downloading.withLock { $0 = true }
                defer { downloading.withLock { $0 = false } }
                // A stalled system download (a hotspot, a VPN) must not hold
                // this task forever; the panel says what to do meanwhile.
                guard ContinuousClock.now - started < .seconds(3600) else { throw AssetWait.timedOut }
                try await Task.sleep(for: .seconds(2))
            case .notReady:
                let download = assetDownload.withLock { slot -> Task<Void, any Error> in
                    if let running = slot { return running }
                    let task = Task {
                        downloading.withLock { $0 = true }
                        defer { downloading.withLock { $0 = false } }
                        try await request.downloadAssets()
                    }
                    slot = task
                    return task
                }
                do {
                    try await download.value
                    return
                } catch {
                    // Let the next attempt try again.
                    assetDownload.withLock { if $0 == download { $0 = nil } }
                    throw error
                }
            @unknown default:
                try await request.downloadAssets()
                return
            }
        }
    }

    enum AssetWait: Error, LocalizedError {
        case timedOut
        var errorDescription: String? { "the model download did not finish within an hour" }
    }

    /// Ours: origin top-left. Vision's: origin bottom-left.
    static func visionPoint(_ p: MirumeCore.NormalizedPoint) -> Vision.NormalizedPoint {
        Vision.NormalizedPoint(x: p.x, y: 1 - p.y)
    }

    /// A mask at its own resolution, stretched over a frame of `size` pixels.
    static func scaled(_ mask: CIImage, to size: CGSize) -> CIImage {
        let extent = mask.extent
        guard extent.width > 0, extent.height > 0 else { return mask }
        return mask
            .transformed(by: CGAffineTransform(translationX: -extent.minX, y: -extent.minY))
            .transformed(by: CGAffineTransform(scaleX: size.width / extent.width, y: size.height / extent.height))
    }
}

extension EditRecipe.MaskShape {
    /// Shapes Vision computes, rather than the engine from parameters.
    public var isAI: Bool {
        switch self {
        case .subject, .people, .select: true
        default: false
        }
    }
}
