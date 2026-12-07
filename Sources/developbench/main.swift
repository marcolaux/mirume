import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation
import MirumeCore
import MirumeDevelop
import Metal
import SQLite3

// developbench — Phase 0 measurements for the develop engine (PLAN.md, "Develop").
//
//   swift run -c release developbench [--viewport 3456x2160] [--iterations 20] [--debug-library] [files…]
//   swift run -c release developbench --bake-film-luts --spektra DIR --out DIR
//
// Read-only. `--debug-library` takes its fixtures from the Debug app's
// library (the only files agents may open for this), never from anywhere else.
// `--bake-film-luts` is the one writing mode: it consumes spektrafilm bundles
// produced offline (docs/FILM-SIM-BAKE.md) and writes the built-in film
// simulations' runtime tables into `--out` — see FilmLutBaking.swift.
// Answers the questions the render graph's design waits on:
//   1. runtime kernel compile time
//   2. RAW open + first fit render, cold
//   3. a white-balance drag done inside CIRAWFilter vs. on a cached linear base
//   4. the same at 100% on a viewport-sized crop
// and reports the process footprint after each file.

struct Options {
    var viewport = CGSize(width: 3456, height: 2160)
    var iterations = 20
    var files: [URL] = []
    var memoryMB = 2048
    var only: String?
    /// `--bake-film-luts`: the spektrafilm bundle root and where the runtime
    /// tables land (the committed home is App/Mirume/Resources/FilmLuts).
    var spektra: URL?
    var out: URL?
    /// `--no-auto-cache`: the context caches only what the graph marks with
    /// `insertingIntermediate(cache: true)`, not every node.
    var autoCache = true
}

func parse() -> Options {
    var options = Options()
    var args = CommandLine.arguments.dropFirst()
    while let arg = args.popFirst() {
        switch arg {
        case "--viewport":
            let parts = (args.popFirst() ?? "").split(separator: "x").compactMap { Double($0) }
            if parts.count == 2 { options.viewport = CGSize(width: parts[0], height: parts[1]) }
        case "--iterations":
            options.iterations = Int(args.popFirst() ?? "") ?? options.iterations
        case "--memory-mb":
            options.memoryMB = Int(args.popFirst() ?? "") ?? options.memoryMB
        case "--only":
            options.only = args.popFirst()
        case "--synthetic":
            options.only = "synthetic"
        case "--bake-film-luts":
            options.only = "bake-film-luts"
        case "--spektra":
            options.spektra = URL(fileURLWithPath: args.popFirst() ?? "")
        case "--out":
            options.out = URL(fileURLWithPath: args.popFirst() ?? "")
        case "--no-auto-cache":
            options.autoCache = false
        case "--hdr-probe":
            options.only = "hdrprobe"
        case "--drag":
            options.only = "drag"
        case "--wipe":
            options.only = "wipe"
        case "--lut-probe":
            options.only = "lutprobe"
        case "--debug-library":
            options.files += debugLibraryRAWs()
        default:
            options.files.append(URL(fileURLWithPath: arg))
        }
    }
    return options
}

/// RAW files the user added to the Debug app's library, opened read-only.
func debugLibraryRAWs() -> [URL] {
    let path = NSHomeDirectory() + "/Library/Application Support/Mirume Debug/library.sqlite"
    var db: OpaquePointer?
    guard sqlite3_open_v2(path, &db, SQLITE_OPEN_READONLY, nil) == SQLITE_OK else { return [] }
    defer { sqlite3_close(db) }
    let sql = """
        SELECT root.path || '/' || file.relative_path FROM file JOIN root ON root.key = file.root_key
        WHERE file.kind = 'raw' AND file.missing_since IS NULL ORDER BY file.file_extension, file.relative_path
        """
    var statement: OpaquePointer?
    guard sqlite3_prepare_v2(db, sql, -1, &statement, nil) == SQLITE_OK else { return [] }
    defer { sqlite3_finalize(statement) }
    var urls: [URL] = []
    while sqlite3_step(statement) == SQLITE_ROW, let text = sqlite3_column_text(statement, 0) {
        urls.append(URL(fileURLWithPath: String(cString: text)))
    }
    return urls
}

/// The footprint's high-water mark since launch, as the kernel keeps it.
func peakFootprintMB() -> Double {
    var info = task_vm_info_data_t()
    var count = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<natural_t>.size)
    let result = withUnsafeMutablePointer(to: &info) {
        $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
            task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count)
        }
    }
    return result == KERN_SUCCESS ? Double(info.ledger_phys_footprint_peak) / 1_048_576 : -1
}

func footprintMB() -> Double {
    var info = task_vm_info_data_t()
    var count = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<natural_t>.size)
    let result = withUnsafeMutablePointer(to: &info) {
        $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
            task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count)
        }
    }
    return result == KERN_SUCCESS ? Double(info.phys_footprint) / 1_048_576 : -1
}

let clock = ContinuousClock()

func ms(_ d: Duration) -> Double {
    Double(d.components.seconds) * 1000 + Double(d.components.attoseconds) / 1e15
}

func time<T>(_ body: () throws -> T) rethrows -> (T, Double) {
    let start = clock.now
    let value = try body()
    return (value, ms(clock.now - start))
}

func summary(_ samples: [Double]) -> String {
    guard !samples.isEmpty else { return "n/a" }
    let sorted = samples.sorted()
    let p = { (q: Double) in sorted[min(sorted.count - 1, Int(Double(sorted.count - 1) * q))] }
    return String(format: "p50 %6.1f ms  p95 %6.1f ms  max %6.1f ms", p(0.5), p(0.95), sorted.last ?? 0)
}

/// Renders into a viewport-sized half-float texture and waits for the GPU,
/// as the live canvas will.
final class Renderer {
    let device: MTLDevice
    let queue: MTLCommandQueue
    let context: CIContext
    let texture: MTLTexture

    init?(viewport: CGSize, memoryMB: Int, autoCache: Bool = true) {
        guard let device = MTLCreateSystemDefaultDevice(), let queue = device.makeCommandQueue() else { return nil }
        let descriptor = MTLTextureDescriptor.texture2DDescriptor(
            pixelFormat: .rgba16Float, width: Int(viewport.width), height: Int(viewport.height), mipmapped: false)
        descriptor.usage = [.shaderWrite, .shaderRead, .renderTarget]
        descriptor.storageMode = .private
        guard let texture = device.makeTexture(descriptor: descriptor) else { return nil }
        self.device = device
        self.queue = queue
        self.texture = texture
        context = CIContext(mtlCommandQueue: queue, options: [
            .cacheIntermediates: autoCache,
            .workingFormat: CIFormat.RGBAh,
            .memoryTarget: memoryMB,
            .name: "developbench.interactive",
        ])
    }

    /// Renders `image` (origin-aligned) into the texture. Returns GPU wall time.
    func render(_ image: CIImage) throws -> Double {
        let rect = image.extent.intersection(CGRect(x: 0, y: 0, width: texture.width, height: texture.height))
        let destination = CIRenderDestination(mtlTexture: texture, commandBuffer: nil)
        destination.colorSpace = CGColorSpace(name: CGColorSpace.extendedLinearDisplayP3)
        // BENCH_STRIPS=n: the viewport in n vertical strips, one task each.
        let strips = max(Int(ProcessInfo.processInfo.environment["BENCH_STRIPS"] ?? "") ?? 1, 1)
        let (_, elapsed) = try time {
            for i in 0..<strips {
                let w = (rect.width / Double(strips)).rounded(.up)
                let strip = CGRect(x: rect.minX + Double(i) * w, y: rect.minY, width: min(w, rect.maxX - (rect.minX + Double(i) * w)), height: rect.height)
                let task = try context.startTask(toRender: image, from: strip, to: destination,
                                                 at: CGPoint(x: strip.minX - rect.minX, y: 0))
                _ = try task.waitUntilCompleted()
            }
        }
        return elapsed
    }
}

func origin(_ image: CIImage) -> CIImage {
    image.transformed(by: CGAffineTransform(translationX: -image.extent.minX, y: -image.extent.minY))
}

/// The app's own filter choice: `DevelopSource.makeFilter` (UTI hint, v9
/// where offered — but never `9.dng`, which the app avoids for its
/// reduced-scale shrink bug), so the bench measures the path users run.
func makeRAW(_ data: Data, _ url: URL) -> CIRAWFilter? {
    DevelopSource.makeFilter(data, hint: url.pathExtension)
}

func bench(_ url: URL, options: Options, renderer: Renderer) {
    print("\n== \(url.lastPathComponent)")
    // Read once so the timings below are decode + render, not NAS I/O.
    let (read, readMS) = time { try? Data(contentsOf: url) }
    guard let data = read else { print("   unreadable"); return }
    print(String(format: "   read %.1f MB in %.0f ms", Double(data.count) / 1_048_576, readMS))
    let (opened, openMS) = time { makeRAW(data, url) }
    guard let probe = opened else { print("   CIRAWFilter: unsupported"); return }
    let native = probe.nativeSize
    let fit = min(options.viewport.width / native.width, options.viewport.height / native.height, 1)
    print(String(format: "   native %.0f×%.0f  decoder %@  open %.1f ms  fit scale %.3f",
                 native.width, native.height, probe.decoderVersion.rawValue, openMS, fit))

    let temperatures: [Float] = (0..<options.iterations).map { 3500 + Float($0 % 10) * 400 }

    // A — white balance inside CIRAWFilter: every change re-runs the RAW pipeline.
    if options.only == nil, let raw = makeRAW(data, url) {
        raw.scaleFactor = Float(fit)
        do {
            guard let first = raw.outputImage else { return }
            let cold = try renderer.render(origin(first))
            var samples: [Double] = []
            for t in temperatures {
                raw.neutralTemperature = t
                guard let image = raw.outputImage else { continue }
                samples.append(try renderer.render(origin(image)))
            }
            print(String(format: "   A in-RAW WB @fit     cold %7.1f ms   drag %@", cold, summary(samples)))
        } catch { print("   A failed: \(error)") }
    }

    // B — linear base cached once, WB/exposure as our own kernel on top.
    let kernels = KernelLibrary.shared
    func postDrag(scale: Double, crop: Bool, label: String) {
        guard let raw = makeRAW(data, url) else { return }
        raw.scaleFactor = Float(scale)
        raw.boostAmount = 0
        do {
            guard var base = raw.outputImage else { return }
            if crop {
                let size = options.viewport
                base = base.cropped(to: CGRect(x: base.extent.midX - size.width / 2,
                                               y: base.extent.midY - size.height / 2,
                                               width: size.width, height: size.height))
            }
            base = origin(base).insertingIntermediate(cache: true)
            let cold = try renderer.render(base)
            var samples: [Double] = []
            for (i, t) in temperatures.enumerated() {
                let warm = Float(t - 5500) / 10000
                let gains = CIVector(x: CGFloat(1 + warm), y: 1, z: CGFloat(1 - warm))
                guard let toned = kernels.linearTone.apply(
                    extent: base.extent, arguments: [base, gains, Float(i % 5) * 0.1]) else { continue }
                samples.append(try renderer.render(toned))
            }
            print(String(format: "   %@ cold %7.1f ms   drag %@", label, cold, summary(samples)))
        } catch { print("   \(label) failed: \(error)") }
    }
    // D — the real engine: WB in the decoder, shadows (local), contrast and a
    // curve, every iteration changing the shadows and the temperature.
    if let source = try? DevelopSource(rawData: data, identifierHint: url.pathExtension) {
        let engine = DevelopEngine()
        func recipe(_ i: Int) -> EditRecipe {
            var r = EditRecipe()
            r.whiteBalance = .init(temperature: Double(temperatures[i % temperatures.count]), tint: 0)
            r.highDynamicRange = .init()
            r.highDynamicRange?.shadows = Double(20 + (i % 5) * 10)
            r.highDynamicRange?.highlights = 30
            r.exposure = .init()
            r.exposure?.contrast = 20
            r.curves = .init()
            r.curves?.rgb = [.init(0, 0), .init(0.25, 0.22), .init(0.75, 0.8), .init(1, 1)]
            // Phase 2: every colour tool on, the editor's table rebuilt each
            // frame as a drag would. BENCH_COLOR=none|balance|editor|all.
            let colour = ProcessInfo.processInfo.environment["BENCH_COLOR"] ?? "all"
            if colour == "none" { return r }
            r.colorBalance = .init()
            r.colorBalance?.shadows = .init(hue: 230, amount: Double(10 + i % 7))
            r.colorBalance?.highlights = .init(hue: 60, amount: 15)
            if colour == "balance" { return r }
            var editor = EditRecipe.ColorEditor()
            editor[.green] = .init(hue: 8, saturation: -20, lightness: 5)
            editor.ranges = [.init(hue: Double(i % 360), width: 40, adjustment: .init(saturation: 30))]
            editor.skinTone = .init()
            editor.skinTone?.uniformityHue = 40
            r.colorEditor = editor
            return r
        }
        let passes = [("D engine @fit        ", fit, false), ("E engine @100% crop  ", 1.0, true)]
            .filter { pass in options.only == "fit" ? !pass.2 : options.only == "full" ? pass.2 : true }
        for (label, scale, crop) in passes {
            do {
                func frame(_ i: Int) -> CIImage {
                    var image = engine.render(source, recipe: recipe(i), scale: scale).image
                    if crop {
                        let size = options.viewport
                        image = origin(image.cropped(to: CGRect(x: image.extent.midX - size.width / 2,
                                                                y: image.extent.midY - size.height / 2,
                                                                width: size.width, height: size.height)))
                    }
                    return image
                }
                let cold = try renderer.render(frame(0))
                var samples: [Double] = []
                for i in 1...options.iterations {
                    let (image, buildMS) = time { frame(i) }
                    samples.append(try renderer.render(image) + buildMS)
                }
                print(String(format: "   %@ cold %7.1f ms   drag %@", label, cold, summary(samples)))
            } catch { print("   \(label) failed: \(error)") }
        }
        // The histogram as the canvas computes it: from the proxy, with the
        // recipe (white balance included) changing every frame.
        let probe = HistogramProbe(context: renderer.context)
        // The first proxy is made in the background: wait for it.
        let waitStart = clock.now
        while engine.renderProxy(source, recipe: recipe(0), context: renderer.context)?.isCurrent != true,
              clock.now - waitStart < .seconds(5) {
            Thread.sleep(forTimeInterval: 0.01)
        }
        print(String(format: "   first proxy ready after %.0f ms", ms(clock.now - waitStart)))
        var histogramSamples: [Double] = []
        var measured = 0
        for i in 0..<options.iterations {
            histogramSamples.append(time {
                if engine.renderProxy(source, recipe: recipe(i), context: renderer.context).flatMap({ probe.measure($0.image) }) != nil {
                    measured += 1
                }
            }.1)
            // Paced like a drag at 60 fps, so background refreshes can land.
            Thread.sleep(forTimeInterval: 0.016)
        }
        print(String(format: "   F histogram (proxy)  drag %@  (%d/%d measured)", summary(histogramSamples), measured, options.iterations))
    }
    print(String(format: "   footprint after engine %.0f MB", footprintMB()))

    if options.only == nil {
        postDrag(scale: fit, crop: false, label: "B post WB @fit      ")
        postDrag(scale: 1, crop: true, label: "C post WB @100% crop")
    }
    print(String(format: "   footprint %.0f MB", footprintMB()))
}

/// `--synthetic`: the develop stages one at a time on a generated
/// viewport-sized gradient, no file and no decode, so a kernel's own cost is
/// what is measured.
func syntheticStages(_ options: Options, renderer: Renderer) {
    let size = options.viewport
    let gradient = CIFilter.smoothLinearGradient()
    gradient.point0 = .zero
    gradient.point1 = CGPoint(x: size.width, y: size.height)
    gradient.color0 = CIColor(red: 0.02, green: 0.1, blue: 0.4)
    gradient.color1 = CIColor(red: 0.9, green: 0.6, blue: 0.2)
    let image = (gradient.outputImage ?? .empty()).cropped(to: CGRect(origin: .zero, size: size))
        .insertingIntermediate(cache: true)
    let source = DevelopSource(stillImage: image)
    let engine = DevelopEngine()
    let stages: [(String, (inout EditRecipe, Int) -> Void)] = [
        ("passthrough", { _, _ in }),
        ("tone (contrast+curve)", { r, i in
            r.exposure = .init(); r.exposure?.contrast = Double(10 + i % 5)
            r.curves = .init(); r.curves?.rgb = [.init(0, 0), .init(0.5, 0.55), .init(1, 1)] }),
        ("hdr shadows", { r, i in r.highDynamicRange = .init(); r.highDynamicRange?.shadows = Double(20 + i % 5) }),
        ("colour balance", { r, i in r.colorBalance = .init(); r.colorBalance?.shadows = .init(hue: 230, amount: Double(10 + i % 7)) }),
        ("colour editor band", { r, i in var e = EditRecipe.ColorEditor(); e[.green] = .init(saturation: Double(-20 - i % 5)); r.colorEditor = e }),
        ("black & white", { r, i in r.blackAndWhite = .init(); r.blackAndWhite?.isEnabled = true; r.blackAndWhite?.red = Double(i % 40) }),
        // Phase 3. Each varies its amount per frame, like a slider drag.
        ("clarity", { r, i in r.clarity = .init(); r.clarity?.clarity = Double(30 + i % 20) }),
        ("structure", { r, i in r.clarity = .init(); r.clarity?.structure = Double(30 + i % 20) }),
        ("dehaze", { r, i in r.dehaze = .init(); r.dehaze?.amount = Double(30 + i % 20) }),
        // The structure family: its bases are made on a 1400 px copy and kept.
        ("mono structure", { r, i in r.monochrome = .init(); r.monochrome?.structure = Double(30 + i % 20) }),
        ("mono fine structure", { r, i in r.monochrome = .init(); r.monochrome?.fineStructure = Double(30 + i % 20) }),
        ("mono structure + fine", { r, i in
            r.monochrome = .init(); r.monochrome?.structure = Double(30 + i % 20); r.monochrome?.fineStructure = 40 }),
        ("sharpening", { r, i in r.sharpening = .init(); r.sharpening?.amount = Double(100 + i % 50) }),
        ("sharpening + halo", { r, i in
            r.sharpening = .init(); r.sharpening?.amount = Double(100 + i % 50); r.sharpening?.haloSuppression = 60 }),
        ("purple fringe", { r, i in r.purpleFringe = .init(); r.purpleFringe?.amount = Double(40 + i % 20) }),
        ("vignette", { r, i in r.vignette = .init(); r.vignette?.amount = Double(-30 - i % 20) }),
        ("grain", { r, i in r.grain = .init(); r.grain?.amount = Double(30 + i % 20) }),
        ("lens distortion", { r, i in r.lens = .init(); r.lens?.distortion = Double(10 + i % 20) }),
        ("lens + CA + falloff", { r, i in
            r.lens = .init(); r.lens?.distortion = Double(10 + i % 20)
            r.lens?.redCyan = 30; r.lens?.blueYellow = -30; r.lens?.lightFalloff = 40 }),
        ("keystone", { r, i in r.keystone = .init(); r.keystone?.vertical = Double(10 + i % 20) }),
        ("colour NR (still)", { r, i in r.noiseReduction = .init(color: Double(30 + i % 20)) }),
        ("lum NR (still)", { r, i in r.noiseReduction = .init(luminance: Double(30 + i % 20)) }),
        ("ALL phase 3", { r, i in
            r.clarity = .init(); r.clarity?.clarity = Double(30 + i % 20); r.clarity?.structure = 30
            r.dehaze = .init(); r.dehaze?.amount = 30
            r.sharpening = .init(); r.sharpening?.amount = Double(100 + i % 50)
            r.purpleFringe = .init(); r.purpleFringe?.amount = 40
            r.vignette = .init(); r.vignette?.amount = -40
            r.grain = .init(); r.grain?.amount = 30
            r.lens = .init(); r.lens?.distortion = 10; r.lens?.lightFalloff = 20
            r.keystone = .init(); r.keystone?.vertical = 15
            r.noiseReduction = .init(luminance: 30, color: 30) }),
    ]
    for (label, edit) in stages {
        var samples: [Double] = []
        for i in 0..<(options.iterations + 3) {
            var recipe = EditRecipe()
            edit(&recipe, i)
            let (frame, buildMS) = time { engine.render(source, recipe: recipe, scale: 1).image }
            let ms = (try? renderer.render(frame)) ?? -1
            if i >= 3 { samples.append(ms + buildMS) }
        }
        print(String(format: "   %-24@ %@", label as NSString, summary(samples)))
    }
}

/// The full Phase 3 recipe: every tool on, at a modest amount.
func fullRecipe() -> EditRecipe {
    var r = EditRecipe()
    r.whiteBalance = .init(temperature: 5200, tint: 0)
    r.exposure = .init(); r.exposure?.exposure = 0.2; r.exposure?.contrast = 15
    r.highDynamicRange = .init(); r.highDynamicRange?.shadows = 30; r.highDynamicRange?.highlights = 20
    r.colorBalance = .init(); r.colorBalance?.shadows = .init(hue: 230, amount: 10)
    r.clarity = .init(); r.clarity?.clarity = 30; r.clarity?.structure = 25
    r.dehaze = .init(); r.dehaze?.amount = 20
    r.sharpening = .init(); r.sharpening?.amount = 120
    r.purpleFringe = .init(); r.purpleFringe?.amount = 40
    r.vignette = .init(); r.vignette?.amount = -30
    r.grain = .init(); r.grain?.amount = 25
    r.lens = .init(); r.lens?.distortion = 10; r.lens?.redCyan = 20; r.lens?.lightFalloff = 20
    r.keystone = .init(); r.keystone?.vertical = 15
    r.noiseReduction = .init(luminance: 30, color: 30)
    // BENCH_LAYERS=n: n layers on top, alternating a radial one (exposure and
    // clarity) and a gradient one (HDR and dehaze). BENCH_LAYER_KIND=tone
    // keeps only exposure in each; =small makes the masks small discs.
    if let count = Int(ProcessInfo.processInfo.environment["BENCH_LAYERS"] ?? ""), count > 0 {
        let kind = ProcessInfo.processInfo.environment["BENCH_LAYER_KIND"] ?? "mixed"
        var layers: [EditRecipe.Layer] = []
        for i in 0..<count {
            var adjustments = EditRecipe()
            if kind == "tone" || kind == "small" || i % 2 == 0 {
                adjustments.exposure = .init(); adjustments.exposure?.exposure = 0.5
                if kind == "mixed" { adjustments.clarity = .init(); adjustments.clarity?.clarity = 30 }
            } else {
                adjustments.highDynamicRange = .init(); adjustments.highDynamicRange?.shadows = 30
                adjustments.dehaze = .init(); adjustments.dehaze?.amount = 20
            }
            let mask: EditRecipe.Mask
            if kind == "small" {
                let x = 0.2 + 0.6 * Double(i % 5) / 5
                mask = .init(components: [.init(.radial(.init(center: .init(x: x, y: 0.3 + 0.1 * Double(i % 4)),
                                                                radiusX: 0.03, radiusY: 0.03, feather: 50)))])
            } else if i % 2 == 0 {
                mask = .init(components: [.init(.radial(.init(center: .init(x: 0.5, y: 0.5), radiusX: 0.3,
                                                                radiusY: 0.2, feather: 60)))])
            } else {
                mask = .init(components: [.init(.linear(.init(start: .init(x: 0.5, y: 0), end: .init(x: 0.5, y: 0.6))))])
            }
            layers.append(.init(name: "layer \(i)", mask: mask, adjustments: adjustments))
        }
        r.layers = layers
    }
    // BENCH_KEEP=hdr,dehaze,…: only those groups stay on (an ablation).
    if let keep = ProcessInfo.processInfo.environment["BENCH_KEEP"]?.split(separator: ",").map(String.init) {
        func off(_ name: String) -> Bool { !keep.contains(name) }
        if off("wb") { r.whiteBalance = nil }
        if off("exposure") { r.exposure = nil }
        if off("hdr") { r.highDynamicRange = nil }
        if off("color") { r.colorBalance = nil }
        if off("clarity") { r.clarity = nil }
        if off("dehaze") { r.dehaze = nil }
        if off("sharp") { r.sharpening = nil }
        if off("fringe") { r.purpleFringe = nil }
        if off("vignette") { r.vignette = nil }
        if off("grain") { r.grain = nil }
        if off("lens") { r.lens = nil }
        if off("keystone") { r.keystone = nil }
        if off("nr") { r.noiseReduction = nil }
    }
    return r
}

/// `--drag`: the full Phase 3 recipe held still, one parameter varied per
/// frame, per slider class, at fit and at 100% (a viewport crop). The source
/// is the first file given (a RAW) or a generated 6000×4000 picture.
func dragStages(_ options: Options, renderer: Renderer) {
    let source: DevelopSource
    let index = Int(ProcessInfo.processInfo.environment["BENCH_FILE"] ?? "") ?? 0
    if index < options.files.count, case let url = options.files[index], let data = try? Data(contentsOf: url),
       let raw = try? DevelopSource(rawData: data, identifierHint: url.pathExtension) {
        source = raw
        print("source \(url.lastPathComponent) (RAW, \(options.files.count) files given; BENCH_FILE picks)")
    } else {
        let gradient = CIFilter.smoothLinearGradient()
        gradient.point0 = .zero
        gradient.point1 = CGPoint(x: 6000, y: 4000)
        gradient.color0 = CIColor(red: 0.02, green: 0.1, blue: 0.4)
        gradient.color1 = CIColor(red: 0.9, green: 0.6, blue: 0.2)
        let image = (gradient.outputImage ?? .empty()).cropped(to: CGRect(x: 0, y: 0, width: 6000, height: 4000))
            .insertingIntermediate(cache: true)
        source = DevelopSource(stillImage: image)
        print("source synthetic 6000×4000 (still)")
    }
    let engine = DevelopEngine()
    // As the app does: the histogram asks for the proxy as soon as the
    // picture is up, and the dehaze airlight is taken from it.
    let waited = clock.now
    while engine.renderProxy(source, recipe: fullRecipe(), context: renderer.context)?.isCurrent != true,
          clock.now - waited < .seconds(10) { Thread.sleep(forTimeInterval: 0.01) }
    print(String(format: "proxy ready after %.0f ms", ms(clock.now - waited)))
    let size = source.orientedSize
    let fit = min(options.viewport.width / size.width, options.viewport.height / size.height, 1)
    // Every frame gets a value no earlier frame had (`u` is a unique fraction
    // of a unit step), so a cache hit on a repeated value cannot flatter the
    // numbers the way a short cycle did.
    let sliders: [(String, (inout EditRecipe, Int) -> Void)] = [
        ("decoder: white balance", { r, i in r.whiteBalance = .init(temperature: 3500 + Double(i) * 37.3, tint: 0) }),
        ("decoder: noise reduction", { r, i in r.noiseReduction = .init(luminance: 20 + Double(i) * 0.71, color: 30) }),
        ("lens: distortion", { r, i in r.lens?.distortion = 5 + Double(i) * 0.53 }),
        ("hdr: shadows", { r, i in r.highDynamicRange?.shadows = 20 + Double(i) * 0.77 }),
        ("hdr: highlights", { r, i in r.highDynamicRange?.highlights = 10 + Double(i) * 0.79 }),
        ("dehaze", { r, i in r.dehaze?.amount = 10 + Double(i) * 0.83 }),
        ("clarity", { r, i in r.clarity?.clarity = 10 + Double(i) * 0.91 }),
        ("pointwise: contrast", { r, i in r.exposure?.contrast = 5 + Double(i) * 0.67 }),
        ("pointwise: colour balance", { r, i in r.colorBalance?.shadows = .init(hue: 230, amount: 5 + Double(i) * 0.59) }),
        ("sharpening", { r, i in r.sharpening?.amount = 80 + Double(i) * 2.9 }),
        ("purple fringe", { r, i in r.purpleFringe?.amount = 20 + Double(i) * 0.97 }),
        ("keystone", { r, i in r.keystone?.vertical = 5 + Double(i) * 0.61 }),
        ("vignette", { r, i in r.vignette?.amount = -10 - Double(i) * 0.89 }),
        ("grain", { r, i in r.grain?.amount = 10 + Double(i) * 0.93 }),
        // Only with BENCH_LAYERS=1 (otherwise there is no layer to change).
        ("layer: exposure", { r, i in r.layers?[0].adjustments.exposure?.exposure = 0.3 + Double(i) * 0.01 }),
        ("layer: clarity", { r, i in r.layers?[0].adjustments.clarity?.clarity = 10 + Double(i) * 0.9 }),
        ("layer: HDR shadows", { r, i in r.layers?[1].adjustments.highDynamicRange?.shadows = 10 + Double(i) * 0.8 }),
        ("layer: opacity", { r, i in r.layers?[0].opacity = 50 + Double(i % 40) + 0.37 * Double(i) }),
    ]
    // BENCH_SCALES=fit|full runs one pass only, in a process of its own, so
    // the footprint is one decoder's and not the sum of two scales'.
    let only = ProcessInfo.processInfo.environment["BENCH_SCALES"]
    for (title, scale, crop) in [("fit", fit, false), ("100%", 1.0, true)]
    where only == nil || (only == "fit") == (title == "fit") {
        print(String(format: "-- %@ (scale %.3f)", title, scale))
        // A cold frame first, so no stage's first-use cost lands in a sample.
        _ = try? renderer.render(origin(engine.render(source, recipe: fullRecipe(), scale: scale).image))
        // BENCH_SLIDERS=prefix,prefix: only sliders whose label starts so.
        let wanted = ProcessInfo.processInfo.environment["BENCH_SLIDERS"]?.split(separator: ",").map(String.init)
        for (label, edit) in sliders where wanted.map({ list in list.contains { label.hasPrefix($0) } }) ?? true {
            var samples: [Double] = []
            for i in 0..<(options.iterations + 3) {
                var recipe = fullRecipe()
                edit(&recipe, i)
                let (frame, buildMS) = time { () -> CIImage in
                    var image = engine.render(source, recipe: recipe, scale: scale).image
                    if crop {
                        let w = min(options.viewport.width, image.extent.width)
                        let h = min(options.viewport.height, image.extent.height)
                        image = origin(image.cropped(to: CGRect(x: image.extent.midX - w / 2,
                                                                y: image.extent.midY - h / 2, width: w, height: h)))
                    }
                    // BENCH_OVERLAY=clip,focus: the canvas's on-screen aids.
                    let overlays = ProcessInfo.processInfo.environment["BENCH_OVERLAY"] ?? ""
                    if overlays.contains("clip") { image = engine.clippingWarning(image) }
                    if overlays.contains("focus") { image = engine.focusPeaking(image, scale: scale, strength: 0.5) }
                    return image
                }
                let gpu: Double
                do { gpu = try renderer.render(frame) } catch {
                    if i == 0 { print("   render failed: \(error)") }
                    gpu = -1
                }
                if i >= 3 { samples.append(gpu + buildMS) }
            }
            print(String(format: "   %-28@ %@   footprint %5.0f MB (peak %5.0f)", label as NSString,
                         summary(samples), footprintMB(), peakFootprintMB()))
        }
    }
    print(String(format: "   footprint %.0f MB, peak %.0f MB", footprintMB(), peakFootprintMB()))
}

/// `--hdr-probe`: the brightest value of a RAW's fit render with the
/// decoder's extended range off and on (it should rise above 1 only on).
func hdrProbe(_ options: Options, renderer: Renderer) {
    let index = Int(ProcessInfo.processInfo.environment["BENCH_FILE"] ?? "") ?? 0
    guard index < options.files.count, case let url = options.files[index], let data = try? Data(contentsOf: url),
          let source = try? DevelopSource(rawData: data, identifierHint: url.pathExtension) else {
        print("no RAW given"); return
    }
    print("   \(url.lastPathComponent)")
    let engine = DevelopEngine()
    for flag in [false, true, false] {
        var recipe = EditRecipe()
        recipe.base = .init()
        recipe.base?.highDynamicRange = flag
        let image = engine.render(source, recipe: recipe, scale: 0.25).image
        let filter = CIFilter.areaMaximum()
        filter.inputImage = image
        filter.extent = image.extent
        var out = [Float](repeating: 0, count: 4)
        if let one = filter.outputImage {
            out.withUnsafeMutableBytes { buffer in
                if let base = buffer.baseAddress {
                    renderer.context.render(one, toBitmap: base, rowBytes: 16, bounds: one.extent, format: .RGBAf,
                                            colorSpace: CGColorSpace(name: CGColorSpace.extendedLinearSRGB))
                }
            }
        }
        print(String(format: "   %@ max rgb %.3f %.3f %.3f", flag ? "HDR on " : "HDR off", out[0], out[1], out[2]))
    }
}

let options = parse()
print("developbench — viewport \(Int(options.viewport.width))×\(Int(options.viewport.height)), \(options.iterations) iterations")
if options.only == "bake-film-luts" {
    // No GPU, no fixtures: a pure-CPU consume of spektrafilm bundles.
    guard let spektra = options.spektra, let out = options.out else {
        print("bake-film-luts: pass --spektra <bundle root> and --out <FilmLuts directory>")
        exit(2)
    }
    do {
        try bakeFilmLuts(spektra: spektra, out: out)
    } catch {
        print("bake-film-luts failed: \(error)")
        exit(1)
    }
    exit(0)
}
let (_, libraryMS) = time { _ = KernelLibrary.shared }
print(String(format: "kernel compile %.1f ms (library init %.1f ms)", ms(KernelLibrary.shared.compileDuration), libraryMS))

guard let renderer = Renderer(viewport: options.viewport, memoryMB: options.memoryMB, autoCache: options.autoCache) else {
    print("no Metal device"); exit(1)
}
print("GPU \(renderer.device.name)")
if options.only == "hdrprobe" {
    hdrProbe(options, renderer: renderer)
    exit(0)
}
if options.only == "drag" {
    dragStages(options, renderer: renderer)
    exit(0)
}
if options.only == "wipe" {
    wipeBench(options, renderer: renderer)
    exit(0)
}
if options.only == "lutprobe" {
    lutProbe(options, renderer: renderer)
    exit(0)
}
if options.only == "synthetic" {
    syntheticStages(options, renderer: renderer)
    exit(0)
}
if options.files.isEmpty { print("no files (pass paths or --debug-library)") }
print(String(format: "footprint at start %.0f MB, CI memory target %d MB", footprintMB(), options.memoryMB))
for url in options.files { autoreleasepool { bench(url, options: options, renderer: renderer) }
    print(String(format: "   footprint after file %.0f MB", footprintMB()))
    renderer.context.clearCaches()
    print(String(format: "   footprint after clearCaches %.0f MB", footprintMB()))
}
