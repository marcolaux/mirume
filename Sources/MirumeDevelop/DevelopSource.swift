import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation
import MirumeCore
import Synchronization
import UniformTypeIdentifiers

/// One picture opened for developing: the decoder state the engine pulls
/// images from, at whatever scale the view or an export needs.
///
/// A RAW keeps its bytes in memory (one NAS read per session, not per
/// slider move) and one `CIRAWFilter` per render scale in use. Core Image
/// caches each filter's demosaic between parameter changes, which is what
/// makes a white-balance drag cost a few milliseconds (docs/DEVELOP.md,
/// Phase 0). Drop the source when the user moves on; its caches go with it.
///
/// Reads only. Nothing here writes to, or keeps open, the source file.
public final class DevelopSource: Sendable {
    public enum Kind: Sendable { case raw, still }

    /// Which picture this is, for anything kept about it: masks, cached frames.
    ///
    /// Never reused, unlike `ObjectIdentifier`, which is a memory address. When a
    /// source is freed, the next one allocated there has the same address, and a
    /// cache keyed on it hands that one the old picture's masks and frames.
    public let instanceID = DevelopSource.nextInstanceID.add(1, ordering: .relaxed).newValue
    private static let nextInstanceID = Atomic<UInt64>(0)

    public let kind: Kind
    /// Pixel size with the file's orientation applied, at scale 1.
    public let orientedSize: CGSize
    /// The camera's white balance, for RAW: what "as shot" means and where
    /// the temperature and tint sliders start.
    public let asShot: (temperature: Double, tint: Double)?
    /// The RAW decoder's own noise reduction settings on a 0…100 scale, where
    /// the camera and decoder version have them, for the sliders to start at.
    /// Nil for a non-RAW and for a setting this decoder does not offer.
    public let noiseDefaults: (luminance: Double?, color: Double?, detail: Double?)?
    /// The decoder's own moiré reduction, 0…100, where supported.
    public let moireDefault: Double?
    /// True for a RAW from a sensor without a colour filter array
    /// (`MonochromeSensor`): one channel, no white balance, no colour to mix.
    public let isMonochromeSensor: Bool
    /// True when the RAW decoder has a luminance noise reduction of its own.
    /// It has none for a monochrome DNG (every `is…Supported` flag is false
    /// there, measured 2026-11-29), and then the engine's own runs instead,
    /// when asked for: such a file gets none by default.
    public let decoderReducesNoise: Bool

    private let raw: RAWState?
    private let still: CIImage?
    private let proxyCache = Mutex<ProxyCache?>(nil)

    // MARK: Opening

    /// Decodes a RAW from bytes already read. The identifier hint is the
    /// file extension; `makeFilter` turns it into the UTI the decoder
    /// actually needs.
    public init(rawData data: Data, identifierHint: String) throws {
        guard let probe = Self.makeFilter(data, hint: identifierHint), let output = probe.outputImage else {
            throw DevelopError.unsupported
        }
        // A decoder that refuses the file reports an empty image, not nil
        // (measured 2026-10-13: a Sony ARW handed a non-UTI hint came back
        // 0×0). An empty source draws nothing and its zeros leak into the
        // canvas's geometry math, so it is refused here.
        let size = output.extent.size
        guard size.width.isFinite, size.height.isFinite, size.width > 0, size.height > 0 else {
            throw DevelopError.unsupported
        }
        kind = .raw
        orientedSize = size
        asShot = (Double(probe.neutralTemperature), Double(probe.neutralTint))
        let defaults = RAWDefaults(probe)
        // Before the first decode, so the filter's own black point (see
        // `RAWState.image`) never costs a second one.
        probe.shadowBias = 0
        noiseDefaults = (defaults.luminance.map { Double($0) * 100 },
                         defaults.color.map { Double($0) * 100 },
                         defaults.detail.map { Double($0) * 100 })
        moireDefault = defaults.moire.map { Double($0) * 100 }
        isMonochromeSensor = MonochromeSensor.isMonochrome(dng: data)
        decoderReducesNoise = defaults.luminance != nil
        raw = RAWState(data: data, hint: identifierHint, first: probe, defaults: defaults)
        still = nil
    }

    /// A non-RAW still from bytes already read: one NAS read for every preset
    /// an export renders it with. Orientation applied.
    public convenience init(stillData data: Data) throws {
        guard let image = CIImage(data: data, options: [.applyOrientationProperty: true]) else {
            throw DevelopError.unsupported
        }
        self.init(stillImage: image)
    }

    /// A non-RAW still: JPEG, HEIC, TIFF, PNG. Orientation applied.
    public convenience init(stillURL url: URL) throws {
        guard let image = CIImage(contentsOf: url, options: [.applyOrientationProperty: true]) else {
            throw DevelopError.unsupported
        }
        self.init(stillImage: image)
    }

    /// Any image already in Core Image's working space: a still, or a video
    /// frame after log correction.
    public init(stillImage image: CIImage) {
        kind = .still
        let origin = image.transformed(by: .init(translationX: -image.extent.minX, y: -image.extent.minY))
        orientedSize = origin.extent.size
        asShot = nil
        noiseDefaults = nil
        moireDefault = nil
        isMonochromeSensor = false
        decoderReducesNoise = false
        raw = nil
        still = origin
    }

    public enum DevelopError: Error { case unsupported }

    // MARK: Pulling images

    /// The source with the decoder-level tools applied (base characteristics,
    /// white balance, and exposure for RAW), at about `scale` of the oriented
    /// size, origin at zero.
    ///
    /// RAW snaps up to the nearest power-of-two scale so slider drags reuse one
    /// filter's cache; `applied` says what was used and the caller transforms
    /// the remainder. When `preferLoadedScale` is true, a RAW reuses a matching
    /// materialised proxy or an already-loaded decoder at or above `requested`
    /// and Lanczos-downscales instead of opening a new `CIRAWFilter` (which
    /// would evict the live view's ~1.4 GB decoder). Stills scale exactly.
    /// `appliedScale(forRequested:)` answers what this call will apply when
    /// `preferLoadedScale` is false, without decoding.
    public func image(scale requested: Double, recipe: EditRecipe,
                      preferLoadedScale: Bool = false) -> (image: CIImage, applied: Double) {
        if let raw {
            let clamped = min(max(requested, 1.0 / 64), 1)
            if preferLoadedScale {
                let long = Double(max(orientedSize.width, orientedSize.height))
                if long > 0, let cached = matchingProxy(for: recipe) {
                    let proxyScale = Double(max(cached.extent.width, cached.extent.height)) / long
                    if proxyScale >= clamped - 1e-4 {
                        let factor = clamped / proxyScale
                        if factor < 0.999 {
                            return (cached.lanczosResampled(by: factor, to: cached.scaledPixelSize(factor)), clamped)
                        }
                        return (cached, proxyScale)
                    }
                }
                let loaded = raw.loadedScale(atLeast: clamped)
                if loaded >= clamped {
                    let decoded = raw.image(scale: loaded, recipe: recipe, asShot: asShot)
                    let factor = clamped / loaded
                    if factor < 0.999 {
                        return (decoded.lanczosResampled(by: factor, to: decoded.scaledPixelSize(factor)), clamped)
                    }
                    return (decoded, loaded)
                }
            }
            let scale = Self.appliedScale(forRequested: requested, isRAW: true)
            return (raw.image(scale: scale, recipe: recipe, asShot: asShot), scale)
        }
        let scale = Self.appliedScale(forRequested: requested, isRAW: false)
        guard var image = still else { return (CIImage.empty(), scale) }
        if scale < 0.999 {
            image = image.lanczosResampled(by: scale, to: image.scaledPixelSize(scale))
        }
        if let balance = recipe.whiteBalance, balance.temperature != nil || balance.tint != nil {
            // A still has no "as shot" to return to; 6500 K / 0 is "unchanged".
            let filter = CIFilter.temperatureAndTint()
            filter.inputImage = image
            filter.neutral = CIVector(x: balance.temperature ?? 6500, y: balance.tint ?? 0)
            filter.targetNeutral = CIVector(x: 6500, y: 0)
            image = filter.outputImage ?? image
        }
        return (image, scale)
    }

    /// The RAW decoder scales currently held in memory, sorted ascending.
    var loadedRAWScales: [Double] {
        raw?.loadedScales ?? []
    }

    /// The scale `image(scale:recipe:)` will apply for a request: clamped,
    /// then — for a RAW — snapped up to the decoder's power-of-two bucket;
    /// a still scales exactly. Callers that key on the result of a render
    /// must key on this, not on what they asked for: inside a bucket the
    /// engine's answer never moves, so a key on the requested scale misses
    /// on every tick while the engine re-renders the same picture — a live
    /// resize's whole drag, measured 2026-10-13: 27–31 ms per frame at an
    /// unchanged applied scale, all of it evaluation of pixels a held
    /// graph already had.
    public func appliedScale(forRequested requested: Double) -> Double {
        Self.appliedScale(forRequested: requested, isRAW: raw != nil)
    }

    /// The same answer without a source, so the bucket arithmetic is
    /// testable without a RAW.
    static func appliedScale(forRequested requested: Double, isRAW: Bool) -> Double {
        let clamped = min(max(requested, 1.0 / 64), 1)
        return isRAW ? Self.snapped(clamped) : clamped
    }

    // MARK: The proxy

    /// What the decoder is told: a proxy rendered under one of these is wrong
    /// under another. Tone and colour tools are not in it; they run on the
    /// proxy.
    private struct DecoderKey: Hashable {
        var base: EditRecipe.BaseCharacteristics?
        var whiteBalance: EditRecipe.WhiteBalance?
        var exposure: Double
        var noiseReduction: EditRecipe.NoiseReduction?
        var moire: Double
        var linearTone: RAWLinearTone.Amounts
    }

    private struct ProxyCache {
        var key: DecoderKey?
        var image: CIImage?
        /// The last key asked for, and since when, to tell a drag from a rest.
        var requested: DecoderKey?
        var requestedSince: ContinuousClock.Instant?
        var isMaking = false
    }

    /// How long decoder settings must rest before the proxy is re-made.
    /// Re-making it means a decode-sized GPU pass (70–400 ms measured), and
    /// doing that during a drag stalled the frames being drawn; so while white
    /// balance moves, the histogram shows the last one, and catches up when
    /// the drag pauses.
    public static let proxySettle: Duration = .milliseconds(150)

    private static let proxyQueue = DispatchQueue(label: "mirume.develop.proxy", qos: .utility)

    /// A small, materialised copy of the decoded picture — decoder tools
    /// applied, nothing else — for the histogram and anything else that needs
    /// the whole frame cheaply.
    ///
    /// Made from the scale already decoded for the view (never a second RAW
    /// decoder: one is ~1.4 GB) and kept as pixels, so the tone and colour
    /// stages run on 512 px instead of re-evaluating the full-resolution graph
    /// every frame, which cost ~85 ms.
    ///
    /// Never blocks. Returns the current proxy and whether it was made under
    /// these decoder settings; when it was not, a fresh one is made in the
    /// background once the settings have rested for `proxySettle`, and the
    /// caller asks again later. The image is nil until the first one is ready.
    private func decoderKey(for recipe: EditRecipe) -> DecoderKey {
        let recipe = recipe.normalized
        return DecoderKey(
            base: kind == .raw ? recipe.base : nil,
            whiteBalance: recipe.whiteBalance,
            exposure: kind == .raw ? (recipe.exposure?.exposure ?? 0) : 0,
            noiseReduction: kind == .raw ? recipe.noiseReduction : nil,
            moire: kind == .raw ? (recipe.moire?.amount ?? -1) : 0,
            linearTone: kind == .raw ? Self.linearTone(of: recipe) : .init())
    }

    private func matchingProxy(for recipe: EditRecipe) -> CIImage? {
        let key = decoderKey(for: recipe)
        return proxyCache.withLock { cache in
            guard let cache, cache.key == key else { return nil }
            return cache.image
        }
    }

    public func proxy(recipe: EditRecipe, longEdge: Double = 512,
                      context: CIContext) -> (image: CIImage?, isCurrent: Bool) {
        let key = decoderKey(for: recipe)
        let now = ContinuousClock.now
        let (current, isCurrent, start) = proxyCache.withLock { cache -> (CIImage?, Bool, Bool) in
            var state = cache ?? ProxyCache()
            if state.requested != key {
                state.requested = key
                state.requestedSince = now
            }
            let isCurrent = state.key == key
            let rested = state.requestedSince.map { now - $0 >= Self.proxySettle } ?? true
            // The very first proxy is made at once: there is nothing to show.
            let start = !isCurrent && !state.isMaking && (rested || state.image == nil)
            if start { state.isMaking = true }
            cache = state
            return (state.image, isCurrent, start)
        }
        if start {
            Self.proxyQueue.async { [self] in
                let made = makeProxy(recipe: recipe, longEdge: longEdge, context: context)
                proxyCache.withLock { cache in
                    var next = cache ?? ProxyCache()
                    next.isMaking = false
                    if let made {
                        next.key = key
                        next.image = made
                    }
                    cache = next
                }
            }
        }
        return (current, isCurrent)
    }

    /// The last proxy made, whatever decoder settings it was made under, or
    /// nil before the first. Never blocks and never starts one.
    /// The camera's own rendering of a RAW: the preview it embedded in the
    /// file, oriented, at most `maxPixelSize` on its long edge. Nil for a
    /// still, and for a RAW without one; never a decode of the RAW itself
    /// (neither `FromImage` option is set). Auto Light aims the tone sliders
    /// at its tones.
    public func embeddedPreview(maxPixelSize: Int = 256) -> CGImage? {
        guard let raw, let file = CGImageSourceCreateWithData(raw.bytes as CFData, nil) else { return nil }
        let options: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageIfAbsent: false,
            kCGImageSourceCreateThumbnailFromImageAlways: false,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: maxPixelSize,
        ]
        return CGImageSourceCreateThumbnailAtIndex(file, 0, options as CFDictionary)
    }

    public var latestProxy: CIImage? {
        proxyCache.withLock { $0?.image }
    }

    private func makeProxy(recipe: EditRecipe, longEdge: Double, context: CIContext) -> CIImage? {
        let long = max(orientedSize.width, orientedSize.height)
        guard long > 0 else { return nil }
        let wanted = min(longEdge / long, 1)
        // The decoded scale nearest the view's, so a RAW is not decoded again.
        let pulled = image(scale: raw?.loadedScale(atLeast: wanted) ?? wanted, recipe: recipe)
        var small = pulled.image
        let factor = wanted / pulled.applied
        if factor < 0.999 {
            small = small.lanczosResampled(by: factor, to: small.scaledPixelSize(factor))
        }
        let extent = small.extent.integral
        guard let space = CGColorSpace(name: CGColorSpace.extendedLinearSRGB),
              let cg = context.createCGImage(small, from: extent, format: .RGBAh, colorSpace: space)
        else { return nil }
        return CIImage(cgImage: cg, options: [.colorSpace: space])
    }

    /// The recipe's highlights and shadows as `RAWLinearTone` takes them.
    fileprivate static func linearTone(of recipe: EditRecipe) -> RAWLinearTone.Amounts {
        guard let hdr = recipe.highDynamicRange else { return .init() }
        return .init(highlights: hdr.highlights / 100, shadows: hdr.shadows / 100)
    }

    /// Powers of two from 1 down to 1/64.
    static func snapped(_ scale: Double) -> Double {
        var snapped = 1.0
        while snapped / 2 >= scale, snapped > 1.0 / 64 { snapped /= 2 }
        return snapped
    }

    /// The `CIRAWFilter` the app opens RAWs with: the hint (a file
    /// extension) translated to the UTI Core Image needs, and the preferred
    /// decoder set. Public for the benchmark CLIs, which measure exactly
    /// this path.
    public static func makeFilter(_ data: Data, hint: String) -> CIRAWFilter? {
        // Core Image's identifier hint is a UTI — the file extension the old
        // comment claimed is not one. Measured on macOS 27.0.1 with a Sony
        // A7 III ARW (2026-10-13): the extension as hint (and nil, and any
        // filename or path) leaves the RAW plugin unengaged — the filter
        // comes back with `supportedDecoderVersions` of `.none` alone and a
        // 0×0 `outputImage`, which every develop path then drew as a blank
        // picture. The extension's UTI, `com.sony.arw-raw-image`, decodes
        // through versions 7–9. A URL-based open needs no hint (the still
        // renderer's path); only bytes need it.
        //
        // A UTI that names no RAW decoder in Core Image's table falls back
        // to the hint as given: DNG is identified from its own bytes, so the
        // extension keeps working there, and an unknown extension loses
        // nothing it had before.
        for identifier in [UTType(filenameExtension: hint)?.identifier, hint].compactMap({ $0 }) {
            guard let filter = CIRAWFilter(imageData: data, identifierHint: identifier),
                  filter.supportedDecoderVersions.contains(where: { $0 != CIRAWDecoderVersion.none })
            else { continue }
            if let decoder = preferredDecoder(from: filter.supportedDecoderVersions) {
                filter.decoderVersion = decoder
            }
            return filter
        }
        return nil
    }

    /// v9 where the camera has it, as CoreImageStillRenderer picks — but not
    /// the DNG line's v9 (`9.dng`): at any `scaleFactor` below 1 it reports
    /// the scaled extent and draws a magnified crop of the frame's top-left
    /// corner. Measured on two Ricoh GR IV Monochrome DNGs (Spearman against
    /// the camera's own JPEG: 0.27 for 9.dng at 0.5 and 0.25, best-matching
    /// crop a 0.5 window at the origin; 0.987 for 6/7/8.dng at every scale and
    /// for 9.dng at 1.0), the picture opened showing only part of itself. The
    /// DNG default, 8.dng, is correct at every scale, so a DNG keeps it.
    ///
    /// The crop is specific to those monochrome DNGs, not to DNGs generally:
    /// a synthetic Bayer DNG is correct under 9.dng at 0.5 and 0.25 (probed
    /// 2026-10-13, extents and four window means matching the scale-1
    /// decode). The exclusion stays anyway — no DNG has shown a measured
    /// benefit from v9 over 8.dng, and a per-file sniff of the DNG's
    /// photometric type to narrow the exclusion would buy nothing yet.
    /// Re-probe when macOS ships a RAW plugin update.
    static func preferredDecoder(from supported: [CIRAWDecoderVersion]) -> CIRAWDecoderVersion? {
        supported.contains(.version9) ? .version9 : nil
    }
}

/// The RAW filters by scale, behind a lock: the render scheduler and a
/// thumbnail job may pull different scales from different threads.
private final class RAWState: Sendable {
    private let data: Data
    private let hint: String
    private let filters: Mutex<[Double: FilterBox]>
    private let defaults: RAWDefaults

    /// At most this many scales stay decoded: fit and the zoomed view's. A
    /// third was a zoom change in flight; each decoder is about 1.4 GB.
    private static let maxScales = 2

    /// The file's bytes, for reading what else the camera put in it.
    var bytes: Data { data }

    init(data: Data, hint: String, first: CIRAWFilter, defaults: RAWDefaults) {
        self.data = data
        self.hint = hint
        self.defaults = defaults
        filters = Mutex([1: FilterBox(first, lastUse: 0)])
    }

    /// The smallest scale already decoded that is at least `scale`, or the
    /// largest decoded one: whatever avoids opening another decoder.
    func loadedScale(atLeast scale: Double) -> Double {
        filters.withLock { filters in
            let scales = filters.keys.sorted()
            return scales.first { $0 >= scale } ?? scales.last ?? 1
        }
    }

    var loadedScales: [Double] {
        filters.withLock { $0.keys.sorted() }
    }

    func image(scale: Double, recipe: EditRecipe, asShot: (temperature: Double, tint: Double)?) -> CIImage {
        filters.withLock { filters in
            let stamp = (filters.values.map(\.lastUse).max() ?? 0) + 1
            let box: FilterBox
            if let existing = filters[scale] {
                box = existing
            } else {
                guard let made = DevelopSource.makeFilter(data, hint: hint) else { return CIImage.empty() }
                made.scaleFactor = Float(scale)
                box = FilterBox(made, lastUse: stamp)
                if filters.count >= Self.maxScales,
                   let oldest = filters.min(by: { $0.value.lastUse < $1.value.lastUse })?.key {
                    filters[oldest] = nil
                }
                filters[scale] = box
            }
            box.lastUse = stamp
            let filter = box.filter

            // Everything this pull would write to the decoder. When it is what
            // the decoder already holds, the decoder's last output is handed
            // back and the filter is not touched at all.
            //
            // The filter is shared: the canvas's render queue, the histogram's
            // proxy, the grid tile, the loupe, Auto Light and the masks all
            // pull from the scale already decoded (`preferLoadedScale`), and
            // the graph a pull returns is lazy — the decoder reads its
            // configuration when the graph is *evaluated*, on whichever thread
            // renders it, long after this lock is released. A write here,
            // even of the value already set (a `CIRAWFilter` setter can
            // invalidate its state whatever the value — see `set`), lands in
            // the middle of another thread's evaluation: after a History jump
            // the canvas spends 300–1000 ms re-decoding while the proxy and
            // the tile pull the same scale with the same recipe, and
            // `scaleFactor` used to be re-assigned on every one of those
            // pulls. The decoder's state belongs to whoever is evaluating it;
            // an identical request has no reason to disturb it.
            let settings = DecoderSettings(recipe: recipe, scale: scale, asShot: asShot,
                                           defaults: defaults, filter: filter)
            if box.settings == settings, let held = box.output {
                return held
            }

            // Written on every *configuration change*, never skipped as "the
            // same value": the v9 DNG decoder shrinks its output again on each
            // read at a reduced scale unless `scaleFactor` has just been
            // assigned (a Ricoh GR IV Monochrome DNG came back 1/2, 1/4, 1/8 …
            // of its size on repeated pulls, so the canvas showed a corner).
            // An unchanged configuration never reads `outputImage` again — it
            // returns the held output above — so that read always follows
            // this assignment.
            filter.scaleFactor = Float(scale)

            // The values come from `settings`, so what is compared above is
            // exactly what is written here.
            set(&filter.boostAmount, settings.boost)
            if let recovery = settings.highlightRecovery, filter.isHighlightRecoveryEnabled != recovery {
                filter.isHighlightRecoveryEnabled = recovery
            }
            if let lens = settings.lensCorrection, filter.isLensCorrectionEnabled != lens {
                filter.isLensCorrectionEnabled = lens
            }
            // Extended range: 1 is the decoder's default extended output.
            set(&filter.extendedDynamicRangeAmount, settings.extendedRange)
            set(&filter.neutralTemperature, settings.temperature)
            set(&filter.neutralTint, settings.tint)
            set(&filter.exposure, settings.exposure)

            // Highlights and shadows, inside the decoder, through one filter
            // object per scale that is always attached (see `RAWLinearTone`).
            //
            // The decoder subtracts its shadow bias before the filter runs and
            // clips what falls below zero, which no lift can restore (12–16%
            // of a Ricoh frame came out exact black, measured 2026-11-05). So
            // the decoder's bias is off for good — changing it is a full
            // re-decode, a 400 ms hitch wherever Shadows crossed zero — and the
            // filter subtracts it instead: all of it at zero, less as the
            // slider goes up. In linear light the bias is
            // bias · 2^(baseline + exposure) / 1024, within 1% on both cameras
            // from −2 to +1 EV, with Linear response and with the HDR flag.
            set(&filter.shadowBias, 0)
            let tone = settings.tone
            if box.linearTone != tone || filter.linearSpaceFilter == nil {
                box.linearTone = tone
                box.pass.amounts = tone
                // The same object, re-assigned: that is what tells the decoder
                // its filter changed, and reusing it lets Core Image keep the
                // caches downstream (every tool on, p95: 107 → 39 ms at fit,
                // 92 → 43 ms at 100%, developbench --drag 2026-11-05).
                filter.linearSpaceFilter = nil
                filter.linearSpaceFilter = box.pass
            }

            // Noise reduction and moiré: nil is the decoder's default, which
            // must be written back, because the filter outlives the recipe
            // that changed it.
            if let amount = settings.luminanceNoise { set(&filter.luminanceNoiseReductionAmount, amount) }
            if let amount = settings.colorNoise { set(&filter.colorNoiseReductionAmount, amount) }
            if let amount = settings.detail { set(&filter.detailAmount, amount) }
            if let amount = settings.moire { set(&filter.moireReductionAmount, amount) }

            guard let output = filter.outputImage else {
                box.settings = nil
                box.output = nil
                return CIImage.empty()
            }
            let placed = output.transformed(by: .init(translationX: -output.extent.minX, y: -output.extent.minY))
            box.settings = settings
            box.output = placed
            return placed
        }
    }

    /// Only assigns on change: a CIRAWFilter setter may invalidate its cache
    /// even when the value is the same.
    private func set(_ property: inout Float, _ value: Float) {
        if property != value { property = value }
    }
}

/// What a fresh decoder starts with, read once from the probe filter before
/// anything is set on it; nil where the decoder has no such control.
private struct RAWDefaults: Sendable {
    var luminance: Float?
    var color: Float?
    var detail: Float?
    var moire: Float?
    var shadowBias: Float
    var baselineExposure: Float

    init(_ filter: CIRAWFilter) {
        shadowBias = filter.shadowBias
        baselineExposure = filter.baselineExposure
        luminance = filter.isLuminanceNoiseReductionSupported ? filter.luminanceNoiseReductionAmount : nil
        color = filter.isColorNoiseReductionSupported ? filter.colorNoiseReductionAmount : nil
        detail = filter.isDetailSupported ? filter.detailAmount : nil
        moire = filter.isMoireReductionSupported ? filter.moireReductionAmount : nil
    }
}

/// `CIRAWFilter` is not `Sendable`; every use is inside `RAWState`'s lock.
/// Every value `RAWState.image` writes to a decoder, in the form it writes
/// it — so two pulls compare equal exactly when the second would leave the
/// filter as the first left it. A control the decoder does not offer is nil
/// on both sides, as it is never written.
private struct DecoderSettings: Equatable {
    var scale: Double
    var boost: Float
    var highlightRecovery: Bool?
    var lensCorrection: Bool?
    var extendedRange: Float
    var temperature: Float
    var tint: Float
    var exposure: Float
    var tone: RAWLinearTone.Amounts
    var luminanceNoise: Float?
    var colorNoise: Float?
    var detail: Float?
    var moire: Float?

    init(recipe: EditRecipe, scale: Double, asShot: (temperature: Double, tint: Double)?,
         defaults: RAWDefaults, filter: CIRAWFilter) {
        let base = recipe.base ?? .init()
        self.scale = scale
        boost = base.toneCurve == .linear ? 0 : 1
        highlightRecovery = filter.isHighlightRecoverySupported ? base.highlightRecovery : nil
        lensCorrection = filter.isLensCorrectionSupported ? base.vendorLensCorrection : nil
        extendedRange = base.highDynamicRange ? 1 : 0
        let balance = recipe.whiteBalance
        temperature = Float(balance?.temperature ?? asShot?.temperature ?? 5000)
        tint = Float(balance?.tint ?? asShot?.tint ?? 0)
        exposure = Float(recipe.exposure?.exposure ?? 0)
        var tone = DevelopSource.linearTone(of: recipe)
        let stops = Double(defaults.baselineExposure) + (recipe.exposure?.exposure ?? 0)
        tone.blackPoint = Double(defaults.shadowBias) * pow(2, stops) / 1024 * (1 - max(tone.shadows, 0))
        self.tone = tone
        let noise = recipe.noiseReduction
        luminanceNoise = filter.isLuminanceNoiseReductionSupported
            ? noise?.luminance.map { Float($0 / 100) } ?? defaults.luminance ?? 0 : nil
        colorNoise = filter.isColorNoiseReductionSupported
            ? noise?.color.map { Float($0 / 100) } ?? defaults.color ?? 0 : nil
        detail = filter.isDetailSupported
            ? noise?.detail.map { Float($0 / 100) } ?? defaults.detail ?? 0 : nil
        moire = filter.isMoireReductionSupported
            ? recipe.moire?.amount.map { Float($0 / 100) } ?? defaults.moire ?? 0 : nil
    }
}

private final class FilterBox: @unchecked Sendable {
    let filter: CIRAWFilter
    var lastUse: Int
    /// What the decoder was last configured with, and the output it gave
    /// for it (origin at zero). An identical pull returns this and writes
    /// nothing (see `RAWState.image`).
    var settings: DecoderSettings?
    var output: CIImage?
    /// What `pass` was last set to.
    var linearTone = RAWLinearTone.Amounts()
    /// This scale's `linearSpaceFilter`, for the life of the decoder.
    let pass = RAWLinearTone()
    init(_ filter: CIRAWFilter, lastUse: Int) {
        self.filter = filter
        self.lastUse = lastUse
    }
}
