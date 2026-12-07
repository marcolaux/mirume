import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation
import MirumeCore

/// The white-balance eyedropper: the temperature and tint that make a picked
/// area neutral grey.
///
/// Solved against the decoder itself rather than with a colour-science model
/// of it: render the area under a candidate balance, measure how far from
/// grey it is, step (Newton, with finite differences), repeat. Each step is a
/// few renders of a small region from the demosaic Core Image already holds,
/// so a pick costs tens of milliseconds and agrees exactly with what the
/// sliders would show, for RAW (in the decoder) and stills
/// (`CITemperatureAndTint`) alike.
public enum WhiteBalancePicker {
    /// - Parameters:
    ///   - point: in the developed picture at scale 1, Core Image coordinates
    ///     (origin bottom-left, crop and rotation applied): what the viewer's
    ///     document calls a point.
    ///   - radius: half the sampled square's side, in the same units.
    /// - Returns: nil when the area is too dark or too clipped to tell.
    public static func neutral(at point: CGPoint, radius: Double = 4, source: DevelopSource,
                               recipe: EditRecipe, context: CIContext,
                               engine: DevelopEngine = .init()) -> EditRecipe.WhiteBalance? {
        // Only what moves pixels or sets their colour before the colour
        // tools: picking neutralises the capture, not a grade on top of it.
        var probe = EditRecipe()
        probe.base = recipe.base
        probe.geometry = recipe.geometry
        probe.lens = recipe.lens
        probe.keystone = recipe.keystone

        let output = GeometryMath.outputSize(recipe.normalized.geometry, input: source.orientedSize)
        let long = max(output.width, output.height)
        guard long > 0 else { return nil }
        // Enough pixels to average noise away, few enough to be quick.
        let scale = min(1024 / Double(long), 1)

        func measure(_ temperature: Double, _ tint: Double) -> SIMD3<Double>? {
            var candidate = probe
            candidate.whiteBalance = .init(temperature: temperature, tint: tint)
            let developed = engine.render(source, recipe: candidate, scale: scale,
                                          cacheIntermediates: false, preferLoadedScale: true)
            let k = developed.scale
            let r = max(radius * k, 1.5)
            let area = CGRect(x: point.x * k - r, y: point.y * k - r, width: 2 * r, height: 2 * r)
                .intersection(developed.image.extent)
            guard !area.isNull, area.width >= 1, area.height >= 1 else { return nil }
            return average(developed.image, in: area, context: context)
        }

        let start = recipe.whiteBalance
        var temperature = start?.temperature ?? source.asShot?.temperature ?? 6500
        var tint = start?.tint ?? source.asShot?.tint ?? 0
        let temperatures = EditRecipe.WhiteBalance.temperatureRange
        let tints = EditRecipe.WhiteBalance.tintRange

        // Work in mireds: equal steps look about equally strong everywhere
        // on the Kelvin scale, which Kelvin itself does not.
        for _ in 0..<8 {
            guard let rgb = measure(temperature, tint), let e = error(rgb) else { return nil }
            if abs(e.x) < 0.002, abs(e.y) < 0.002 { break }
            let mired = 1e6 / temperature
            let dm = 8.0, dt = 4.0
            guard let rgbM = measure(1e6 / (mired + dm), tint), let eM = error(rgbM),
                  let rgbT = measure(temperature, tint + dt), let eT = error(rgbT) else { return nil }
            // Jacobian columns: change in error per mired and per tint unit.
            let j11 = (eM.x - e.x) / dm, j21 = (eM.y - e.y) / dm
            let j12 = (eT.x - e.x) / dt, j22 = (eT.y - e.y) / dt
            let det = j11 * j22 - j12 * j21
            guard abs(det) > 1e-12 else { return nil }
            var stepM = -(j22 * e.x - j12 * e.y) / det
            var stepT = -(-j21 * e.x + j11 * e.y) / det
            // Damped: a long first step through a strong cast can overshoot
            // into the decoder's clamps.
            stepM = min(max(stepM, -60), 60)
            stepT = min(max(stepT, -40), 40)
            let nextMired = min(max(mired + stepM, 1e6 / temperatures.upperBound), 1e6 / temperatures.lowerBound)
            temperature = 1e6 / nextMired
            tint = min(max(tint + stepT, tints.lowerBound), tints.upperBound)
        }
        return .init(temperature: temperature.rounded(), tint: (tint * 10).rounded() / 10)
    }

    /// How far from grey: log ratios of red and blue to green. Nil for an
    /// area too dark to measure or clipped (a blown highlight has no colour
    /// left to neutralise).
    static func error(_ rgb: SIMD3<Double>) -> SIMD2<Double>? {
        guard rgb.x > 1e-4, rgb.y > 1e-4, rgb.z > 1e-4 else { return nil }
        return SIMD2(log(rgb.x / rgb.y), log(rgb.z / rgb.y))
    }

    /// The mean linear RGB of an area, measured on the GPU: one pixel read back.
    public static func average(_ image: CIImage, in area: CGRect, context: CIContext) -> SIMD3<Double>? {
        let filter = CIFilter.areaAverage()
        filter.inputImage = image
        filter.extent = area
        guard let output = filter.outputImage,
              let space = CGColorSpace(name: CGColorSpace.extendedLinearSRGB) else { return nil }
        var pixel = [Float](repeating: 0, count: 4)
        context.render(output, toBitmap: &pixel, rowBytes: 16,
                       bounds: CGRect(origin: output.extent.origin, size: CGSize(width: 1, height: 1)), format: .RGBAf, colorSpace: space)
        return SIMD3(Double(pixel[0]), Double(pixel[1]), Double(pixel[2]))
    }
}
