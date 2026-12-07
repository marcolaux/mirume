import CoreImage
import Foundation
import MirumeCore
import MirumeMedia
import simd

/// Bakes a recipe's colour stages into a `.cube` table — the "export look as
/// LUT" half of the develop engine (COMPARE-LUT-PLAN C4), paired with
/// `CubeLUTWriter.write`, which formats whatever this returns.
///
/// The lattice is rendered, never transcribed: one image whose pixels are the
/// export domain's lattice points, run through the real `DevelopEngine` graph
/// for the reduced recipe. There is no CPU copy of the colour maths to drift
/// from, no stage order to keep in step with — whatever the kernel does to a
/// pixel of a photograph, it does to a lattice point. What survives into the
/// table is exactly what the user's look does.
///
/// **Conventions.** The `LUTCube` this returns is the *un-adapted* `.cube`
/// convention, deliberately different from `LUTAdapter.bake`'s: the adapter's
/// cubes are pre-adapted for `CIColorCube` (input = working-linear-sRGB,
/// output in the LUT's own encoding) and are runtime machinery, while these
/// are the file — input indexed by the export domain's own encoding (sRGB
/// display values for `.displaySRGB`, the camera's normalised code values for
/// the log domains) and output in display signal (sRGB OETF, respectively the
/// BT.709 OETF — the encoding the engine itself tags a LUT stage's output
/// with at `.sRGB` / `.itur_709`, `DevelopEngine.lutStage`). Feeding an
/// exported cube straight to `CIColorCube` without `LUTAdapter.bake` would
/// mis-grade it; that is the path a re-imported one takes anyway.
///
/// The input side is the inverse of `LUTAdapter.encoded`'s two halves: a
/// camera-domain code value is decoded to scene linear and carried from the
/// camera's gamut into 709, so a lattice point *and* the runtime sample that
/// later reads its cell are encoded into the domain the same way.
public enum ExportLUT {
    public enum Error: Swift.Error, Sendable, Equatable {
        /// The lattice must have at least two samples per axis to be a table
        /// at all; 65 is the plan's wide non-Lumix ceiling. (Lumix's own cap
        /// of 33 is the export sheet's job to enforce; the parser reads
        /// tables up to 65 as well, so an export at that size re-imports.)
        case unsupportedDimension(Int)
        /// The rendered lattice came back at another size than it was sent
        /// — a graph change that broke the bake rather than the look.
        case unexpectedOutputSize(width: Int, height: Int)
    }

    /// The recipe's colour stages as a `.cube`-convention table.
    public static func bake(
        recipe: EditRecipe,
        dimension: Int = 33,
        domain: EditRecipe.LUTDomain = .displaySRGB,
        luts: (any LUTResolving)? = nil
    ) throws -> LUTCube {
        guard (2...65).contains(dimension) else {
            throw Error.unsupportedDimension(dimension)
        }
        // Same honesty rule as the adapter's bake: a camera curve nobody has
        // published cannot be encoded into, and a plausible wrong answer is
        // the one mis-grade this feature exists never to ship.
        guard domain == .displaySRGB || domain.logInput != nil else {
            throw LUTAdapter.BakeError.unpublishedCurve(domain)
        }

        let reduced = bakeableRecipe(recipe).reduced
        let engine = DevelopEngine(kernels: .shared, luts: luts)
        let lattice = try latticeImage(dimension: dimension, domain: domain)
        let rendered = engine.render(DevelopSource(stillImage: lattice), recipe: reduced, scale: 1).image

        return try cells(from: rendered, dimension: dimension, domain: domain)
    }

    /// The recipe reduced to what a LUT can carry: exposure, levels, curves,
    /// colour balance, colour editor, black and white, and the LUT itself (a
    /// look export flattens the stages but keeps the look it was given).
    ///
    /// Everything else is nil-ed out, and named — the export sheet shows the
    /// list. What is gone and why: local stages (HDR, dehaze, clarity) and
    /// layers depend on guides built from the picture itself, so on a lattice
    /// they would bake a different look than on any photograph; geometry,
    /// detail, vignette, grain and sharpening are not pointwise colour; noise
    /// reduction, lens and moiré work on source structure the lattice does not
    /// have; white balance and the base characteristics are decoder-level
    /// tools — applied *before* the first pixel the engine colours, so baking
    /// them would silently shift the table's input domain away from the one
    /// its cells are indexed by.
    public static func bakeableRecipe(_ whole: EditRecipe) -> (reduced: EditRecipe, excluded: [String]) {
        var reduced = whole
        var excluded: [String] = []

        func dropIfPresent<T>(_ path: WritableKeyPath<EditRecipe, T?>, named name: String) {
            if reduced[keyPath: path] != nil { excluded.append(name) }
            reduced[keyPath: path] = nil
        }

        // Engine stage order (DevelopEngine.graph's header): NR, lens, HDR,
        // dehaze, local contrast, the pointwise develop, the LUT, sharpening
        // and fringe, geometry, the finish. Listed in that order so the sheet
        // shows what the graph will run without.
        dropIfPresent(\.noiseReduction, named: "noiseReduction")
        dropIfPresent(\.lens, named: "lens")
        dropIfPresent(\.base, named: "base")
        dropIfPresent(\.whiteBalance, named: "whiteBalance")
        dropIfPresent(\.highDynamicRange, named: "highDynamicRange")
        dropIfPresent(\.dehaze, named: "dehaze")
        dropIfPresent(\.clarity, named: "clarity")
        dropIfPresent(\.moire, named: "moire")
        dropIfPresent(\.smoothing, named: "smoothing")
        // The toning is pointwise and bakes; structure by tonal range is local.
        if reduced.monochrome?.hasStructure == true {
            excluded.append("monochrome")
            reduced.monochrome?.resetStructure()
        }
        dropIfPresent(\.adaptiveTone, named: "adaptiveTone")
        // Its curve depends on the picture's own brightest and darkest tone.
        dropIfPresent(\.protection, named: "protection")
        dropIfPresent(\.layers, named: "layers")
        dropIfPresent(\.sharpening, named: "sharpening")
        dropIfPresent(\.purpleFringe, named: "purpleFringe")
        dropIfPresent(\.geometry, named: "geometry")
        dropIfPresent(\.keystone, named: "keystone")
        dropIfPresent(\.vignette, named: "vignette")
        dropIfPresent(\.burnEdges, named: "burnEdges")
        dropIfPresent(\.grain, named: "grain")

        return (reduced, excluded)
    }

    // MARK: The lattice

    /// One pixel per lattice point, blue slowest and red fastest — the cube's
    /// own walk order, laid out as a `dimension × dimension²` image. Pixels
    /// hold the domain-decoded *scene-linear* value of their coordinate, so
    /// the engine sees what a photograph seen through the same domain would:
    /// an sRGB display value decoded, a camera code value curve-decoded and
    /// carried from the camera's gamut into the working space's 709.
    ///
    /// Built through `bitmapData` and never `CIImage(color:)`-composed: at the
    /// plan's wide size this is 4225 × 65 pixels, and the pixels must be
    /// *exact* lattice points — any blend or rounding on the way in lands the
    /// lookup between cells and bakes a look the engine never rendered.
    private static func latticeImage(dimension: Int, domain: EditRecipe.LUTDomain) throws -> CIImage {
        var pixels = [Float]()
        pixels.reserveCapacity(dimension * dimension * dimension * 4)
        let step = 1.0 / Double(dimension - 1)

        for blue in 0..<dimension {
            for green in 0..<dimension {
                for red in 0..<dimension {
                    let cell = SIMD3(Double(red), Double(green), Double(blue)) * step
                    let linear = try sceneLinear(cell, domain: domain)
                    pixels.append(Float(linear.x))
                    pixels.append(Float(linear.y))
                    pixels.append(Float(linear.z))
                    pixels.append(1)
                }
            }
        }

        let data = pixels.withUnsafeBufferPointer { Data(buffer: $0) }
        return CIImage(
            bitmapData: data, bytesPerRow: dimension * 16,
            size: CGSize(width: dimension, height: dimension * dimension),
            format: .RGBAf, colorSpace: CGColorSpace(name: CGColorSpace.extendedLinearSRGB)
        )
    }

    /// A lattice coordinate decoded out of `domain` into scene-linear 709 —
    /// the inverse of `LUTAdapter.encoded`, the same pairing table.
    static func sceneLinear(_ code: SIMD3<Double>, domain: EditRecipe.LUTDomain) throws -> SIMD3<Double> {
        switch domain {
        case .displaySRGB:
            return SIMD3(sRGBDecode(code.x), sRGBDecode(code.y), sRGBDecode(code.z))
        default:
            guard let input = domain.logInput else {
                throw LUTAdapter.BakeError.unpublishedCurve(domain)
            }
            let inGamut = SIMD3(
                input.curve.sceneLinear(fromCodeValue: code.x),
                input.curve.sceneLinear(fromCodeValue: code.y),
                input.curve.sceneLinear(fromCodeValue: code.z)
            )
            return input.gamut.matrix(to: .rec709) * inGamut
        }
    }

    /// A working-linear render result, encoded into what the cells must hold:
    /// the sRGB OETF for the display domain, the BT.709 OETF for the camera
    /// log domains — the transfer functions the engine itself assumes when it
    /// tags a LUT stage's output `.sRGB` / `.itur_709` and matches it back
    /// into the working space. The duplicated four-line formula mirrors
    /// `LogToRec709.oetf709` (private in Media, and Core Image matches from
    /// the colour space, so the encoding this produces has to be what that
    /// tag decodes); the round-trip test is what keeps the two honest.
    static func displaySignal(_ linear: SIMD3<Double>, domain: EditRecipe.LUTDomain) -> SIMD3<Double> {
        let encode = domain == .displaySRGB ? sRGBSignal : oetf709
        return SIMD3(encode(linear.x), encode(linear.y), encode(linear.z))
    }

    private static func sRGBSignal(_ x: Double) -> Double {
        x <= 0.0031308 ? 12.92 * x : 1.055 * pow(x, 1 / 2.4) - 0.055
    }

    private static func sRGBDecode(_ x: Double) -> Double {
        x <= 0.04045 ? x / 12.92 : pow((x + 0.055) / 1.055, 2.4)
    }

    /// ITU-R BT.709 OETF, "the published constants, in the direction the
    /// standard gives them" — as `LogToRec709.oetf709` puts it.
    private static func oetf709(_ x: Double) -> Double {
        x < 0.018 ? 4.5 * x : 1.099 * pow(x, 0.45) - 0.099
    }

    // MARK: Reading back

    /// The rendered lattice read back out of the working space and encoded
    /// into cells. The read-back rows walk in the same blue-slowest order the
    /// lattice was built in, so a pixel's position and its cell's position are
    /// the same index — one linear buffer, no reindexing.
    private static func cells(from rendered: CIImage, dimension: Int, domain: EditRecipe.LUTDomain) throws -> LUTCube {
        let width = Int(rendered.extent.width), height = Int(rendered.extent.height)
        guard width == dimension, height == dimension * dimension else {
            throw Error.unexpectedOutputSize(width: width, height: height)
        }

        var buffer = [Float](repeating: 0, count: width * height * 4)
        let context = CIContext(options: [
            .workingColorSpace: CGColorSpace(name: CGColorSpace.extendedLinearSRGB) as Any,
            .cacheIntermediates: false,
        ])
        buffer.withUnsafeMutableBytes { raw in
            if let base = raw.baseAddress {
                context.render(rendered, toBitmap: base, rowBytes: width * 16,
                               bounds: rendered.extent, format: .RGBAf,
                               colorSpace: CGColorSpace(name: CGColorSpace.extendedLinearSRGB))
            }
        }

        var values = [Float]()
        values.reserveCapacity(dimension * dimension * dimension * 4)
        for pixel in 0..<(dimension * dimension * dimension) {
            let base = pixel * 4
            let linear = SIMD3(Double(buffer[base]), Double(buffer[base + 1]), Double(buffer[base + 2]))
            let cell = displaySignal(linear, domain: domain)
            values.append(Float(cell.x))
            values.append(Float(cell.y))
            values.append(Float(cell.z))
            values.append(1)
        }
        return LUTCube(
            dimension: dimension,
            data: values.withUnsafeBufferPointer { Data(buffer: $0) }
        )
    }
}