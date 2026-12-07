import CoreImage
import Foundation
import MirumeCore
import MirumeDevelop

// developbench --lut-probe [--out DIR] files… — the engine's own base render
// of a RAW, dumped as linear floats for a numbers-only look at what a LUT
// would then do to it (docs/FILM-SIM-BAKE.md, 2026-11-09: the shadow
// question). Read-only on the input; writes `<stem>.f32` (RGBA float32, row
// major, extended linear sRGB) and `<stem>.json` (width, height) into --out.
//
// The point of going through the engine rather than rawpy: the app's default
// RAW rendering has its own exposure and tone, and a LUT verdict is only
// worth something against the picture the LUT stage actually receives.

func lutProbe(_ options: Options, renderer: Renderer) {
    guard let out = options.out else {
        print("lut-probe: pass --out <directory>")
        exit(2)
    }
    try? FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)
    guard let linear = CGColorSpace(name: CGColorSpace.extendedLinearSRGB) else { return }
    let engine = DevelopEngine()
    for url in options.files {
        guard let data = try? Data(contentsOf: url),
              let source = try? DevelopSource(rawData: data, identifierHint: url.pathExtension) else {
            print("\(url.lastPathComponent): not a RAW the engine opens")
            continue
        }
        let long = max(source.orientedSize.width, source.orientedSize.height, 1)
        let scale = min(768 / Double(long), 1)
        let image = engine.render(source, recipe: EditRecipe(), scale: scale).image
        let extent = image.extent.integral
        let width = Int(extent.width), height = Int(extent.height)
        var floats = [Float](repeating: 0, count: width * height * 4)
        floats.withUnsafeMutableBytes { buffer in
            renderer.context.render(image, toBitmap: buffer.baseAddress!, rowBytes: width * 16,
                                    bounds: extent, format: .RGBAf, colorSpace: linear)
        }
        let stem = url.deletingPathExtension().lastPathComponent
        do {
            try floats.withUnsafeBufferPointer { Data(buffer: $0) }.write(to: out.appending(path: "\(stem).f32"))
            try JSONSerialization.data(withJSONObject: ["width": width, "height": height])
                .write(to: out.appending(path: "\(stem).json"))
        } catch {
            print("\(stem): write failed: \(error)")
            continue
        }
        // Luminance percentiles of the base, so the dump can be sanity-read
        // without python.
        var y: [Float] = []
        y.reserveCapacity(width * height)
        for i in stride(from: 0, to: floats.count, by: 4) {
            y.append(0.2126 * floats[i] + 0.7152 * floats[i + 1] + 0.0722 * floats[i + 2])
        }
        y.sort()
        func p(_ q: Double) -> Float { y[min(Int(Double(y.count - 1) * q / 100), y.count - 1)] }
        print(String(format: "%@ %d×%d  p1 %.4f  p5 %.4f  p25 %.4f  p50 %.4f  p75 %.4f  p95 %.4f  p99 %.4f  max %.3f",
                     stem as NSString, width, height, p(1), p(5), p(25), p(50), p(75), p(95), p(99), y.last ?? 0))
    }
}
