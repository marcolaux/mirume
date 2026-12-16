import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation
import MirumeCore
import MirumeDevelop

// swiftref — renders a develop-quality job with the Swift engine of the
// v0.1.4 Mac app (`MirumeDevelop.DevelopEngine`), the same way its export did:
// the whole picture at scale 1, then cut and reduced.
//
//   swiftref <job.json>
//
// The job format and the output files are described in tools/quality/README.md.
// The source is opened read-only; the only files written are the renders and
// `index.json` inside the job's `outDir`.

struct Job: Decodable {
    struct Crop: Decodable {
        var name: String
        /// Centre of the crop, 0…1 from the top-left of the developed picture.
        var cx: Double
        var cy: Double
        /// Edge of the square crop, in pixels of the full-size render.
        var size: Int
    }
    struct Scenario: Decodable {
        var id: String
        var recipe: EditRecipe
    }
    var source: String
    var outDir: String
    var overviewLongEdge: Int
    var crops: [Crop]
    var scenarios: [Scenario]
}

struct Index: Encodable {
    struct Image: Encodable {
        var scenario: String
        var view: String
        var file: String
        var width: Int
        var height: Int
    }
    struct Timing: Encodable {
        var scenario: String
        var ms: Double
    }
    var engine = "swift"
    var source: String
    var fullWidth: Int
    var fullHeight: Int
    var images: [Image] = []
    var timings: [Timing] = []
    var failures: [String] = []
}

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(1)
}

guard CommandLine.arguments.count == 2 else { fail("usage: swiftref <job.json>") }
let jobURL = URL(fileURLWithPath: CommandLine.arguments[1])
guard let jobData = try? Data(contentsOf: jobURL) else { fail("cannot read \(jobURL.path)") }
let job: Job
do { job = try JSONDecoder().decode(Job.self, from: jobData) } catch { fail("bad job: \(error)") }

let sourceURL = URL(fileURLWithPath: job.source)
let outDir = URL(fileURLWithPath: job.outDir, isDirectory: true)
try? FileManager.default.createDirectory(at: outDir, withIntermediateDirectories: true)

let source: DevelopSource
do {
    if MediaClassifier.rawExtensions.contains(sourceURL.pathExtension.lowercased()) {
        let data = try Data(contentsOf: sourceURL, options: .mappedIfSafe)
        source = try DevelopSource(rawData: data, identifierHint: sourceURL.pathExtension)
    } else {
        source = try DevelopSource(stillURL: sourceURL)
    }
} catch { fail("cannot open \(sourceURL.lastPathComponent): \(error)") }

let context = ExportRenderer.context
let engine = DevelopEngine()
guard let sRGB = CGColorSpace(name: CGColorSpace.sRGB),
      let linear = CGColorSpace(name: CGColorSpace.extendedLinearSRGB) else { fail("no colour space") }

/// `image` as 16-bit sRGB, rows top to bottom, three samples per pixel.
func rgb16(_ image: CIImage, bounds: CGRect) -> Data {
    let width = Int(bounds.width), height = Int(bounds.height)
    let rowBytes = width * 8
    var rgba = [UInt16](repeating: 0, count: width * height * 4)
    rgba.withUnsafeMutableBytes { buffer in
        if let base = buffer.baseAddress {
            context.render(image, toBitmap: base, rowBytes: rowBytes, bounds: bounds,
                           format: .RGBA16, colorSpace: sRGB)
        }
    }
    var rgb = [UInt16](repeating: 0, count: width * height * 3)
    for i in 0..<(width * height) {
        rgb[i * 3] = rgba[i * 4]
        rgb[i * 3 + 1] = rgba[i * 4 + 1]
        rgb[i * 3 + 2] = rgba[i * 4 + 2]
    }
    return rgb.withUnsafeBufferPointer { Data(buffer: $0) }
}

var index = Index(source: sourceURL.lastPathComponent, fullWidth: 0, fullHeight: 0)
let clock = ContinuousClock()

for scenario in job.scenarios {
    let start = clock.now
    let developed = engine.render(source, recipe: scenario.recipe, scale: 1, cacheIntermediates: false)
    var image = developed.image
    if image.extent.origin != .zero {
        image = image.transformed(by: .init(translationX: -image.extent.minX, y: -image.extent.minY))
    }
    let full = CGRect(x: 0, y: 0, width: image.extent.width.rounded(.down), height: image.extent.height.rounded(.down))
    // Once, as the export does: every view below is cut from this bitmap, so
    // the develop graph runs a single time per scenario.
    guard let cg = context.createCGImage(image.clampedToExtent().cropped(to: full), from: full,
                                         format: .RGBAh, colorSpace: linear) else {
        index.failures.append(scenario.id)
        continue
    }
    let whole = CIImage(cgImage: cg, options: [.colorSpace: linear])
    let width = Int(full.width), height = Int(full.height)
    index.fullWidth = width
    index.fullHeight = height

    func write(_ view: String, _ picture: CIImage, _ bounds: CGRect) {
        let name = "\(scenario.id).\(view).u16"
        do {
            try rgb16(picture, bounds: bounds).write(to: outDir.appendingPathComponent(name))
            index.images.append(.init(scenario: scenario.id, view: view, file: name,
                                      width: Int(bounds.width), height: Int(bounds.height)))
        } catch { index.failures.append("\(scenario.id).\(view)") }
    }

    let factor = min(1, Double(job.overviewLongEdge) / Double(max(width, height)))
    let scaler = CIFilter.lanczosScaleTransform()
    scaler.inputImage = whole.clampedToExtent()
    scaler.scale = Float(factor)
    scaler.aspectRatio = 1
    let small = CGRect(x: 0, y: 0, width: (Double(width) * factor).rounded(.down),
                       height: (Double(height) * factor).rounded(.down))
    if let reduced = scaler.outputImage { write("overview", reduced.cropped(to: small), small) }

    for crop in job.crops {
        let size = min(crop.size, width, height)
        let left = min(max(Int(crop.cx * Double(width)) - size / 2, 0), width - size)
        let top = min(max(Int(crop.cy * Double(height)) - size / 2, 0), height - size)
        // Core Image counts rows from the bottom.
        let rect = CGRect(x: left, y: height - top - size, width: size, height: size)
        let cut = whole.cropped(to: rect).transformed(by: .init(translationX: -rect.minX, y: -rect.minY))
        write(crop.name, cut, CGRect(x: 0, y: 0, width: size, height: size))
    }
    let elapsed = clock.now - start
    let ms = Double(elapsed.components.seconds) * 1000 + Double(elapsed.components.attoseconds) / 1e15
    index.timings.append(.init(scenario: scenario.id, ms: ms))
    FileHandle.standardError.write(Data(String(format: "swift  %-28@ %7.0f ms\n", scenario.id as NSString, ms).utf8))
}

let encoder = JSONEncoder()
encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
do {
    try encoder.encode(index).write(to: outDir.appendingPathComponent("index.json"))
} catch { fail("cannot write index.json: \(error)") }
exit(index.failures.isEmpty ? 0 : 1)
