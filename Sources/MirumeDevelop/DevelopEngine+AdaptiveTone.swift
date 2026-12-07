import CoreImage
import Foundation
import MirumeCore

// The adaptive tone group (`EditRecipe.AdaptiveTone`): tone by surroundings.
//
// One model for all four sliders, fitted on 2026-11-30 to Silver Efex's own
// renders of the measuring chart (`research_notes/Silver Efex hands-on/`):
//
//     y' = y + a · ( shift(y) + local(y) · (y − B) )
//
// (the engine reads the wide group's curves at y without its fine texture,
// which the fit did not need on a chart's smooth ramp; see the kernel)
//
// y is display luminance, B a plain Gaussian blur of it, a the slider as a
// fraction. `shift` moves a tone by its own brightness; `local` pulls it away
// from its surroundings (positive: more large-scale local contrast) or
// towards them (negative: the "soft" of Soft Contrast). Fit over the chart,
// levels of 255 RMS: about 2 to 5 at half strength, 4 to 10 at full.

extension DevelopEngine {
    /// The blurs' sigmas as fractions of the long edge: Dynamic Brightness
    /// and both Amplify sliders share the wide one (Amplify Blacks alone
    /// fitted 0.27 a little better), Soft Contrast needs its own.
    static let adaptiveWide = 0.183
    static let adaptiveNarrow = 0.046
    /// The blur that takes fine texture out of the tone the wide group's
    /// curves are read at, and how much the small copy may differ from that
    /// blur around a pixel (display luminance, as a root mean square) and
    /// still count as texture; 2.5 times that is an edge. Chosen on the
    /// measuring chart: texture gains from 0.6…1.9 to 1.0…2.7 against Silver
    /// Efex's 1.05…2.6, and nothing drawn beside a 20|235 edge.
    static let adaptiveNear = 0.003
    static let adaptiveTextureLimit = 0.02

    /// The fitted curves at full strength: nine knots on display luminance
    /// 0…1, zero at both ends. Smoothed from the 18-knot fit, which carried
    /// wiggles of the chart.
    enum AdaptiveCurves {
        static let dynamicUpShift: [Double] = [0.000, 0.226, 0.213, 0.176, 0.138, 0.092, 0.006, -0.007, 0.000]
        static let dynamicUpLocal: [Double] = [0.000, 0.223, 0.337, 0.416, 0.245, 0.314, 0.348, 0.068, 0.000]
        static let dynamicDownShift: [Double] = [0.000, -0.054, -0.086, -0.121, -0.155, -0.159, -0.253, -0.253, 0.000]
        static let dynamicDownLocal: [Double] = [0.000, 0.047, 0.138, 0.388, 0.269, 0.295, 0.664, 0.338, 0.000]
        static let whitesShift: [Double] = [0.000, 0.399, 0.365, 0.285, 0.199, 0.070, -0.086, -0.030, 0.000]
        static let whitesLocal: [Double] = [0.000, 0.774, 1.069, 1.074, 0.828, 1.302, 1.012, 0.172, 0.000]
        static let blacksShift: [Double] = [0.000, 0.042, -0.021, -0.046, -0.177, -0.239, -0.512, -0.544, 0.000]
        static let blacksLocal: [Double] = [0.000, 0.296, 0.447, 1.128, 1.087, 1.227, 1.864, 1.088, 0.000]
        static let softUpShift: [Double] = [0.000, -0.152, -0.229, -0.187, 0.002, 0.153, 0.221, 0.150, 0.000]
        static let softUpLocal: [Double] = [0.000, -0.223, -0.644, -1.058, -1.261, -0.727, -0.617, -0.235, 0.000]
        static let softDownShift: [Double] = [0.000, 0.207, 0.253, 0.186, -0.004, -0.168, -0.296, -0.248, 0.000]
        static let softDownLocal: [Double] = [0.000, 0.351, 0.757, 1.087, 1.239, 0.852, 0.984, 0.494, 0.000]
    }

    /// The three curves the kernel applies, summed over the sliders.
    static func adaptiveCurves(_ tone: EditRecipe.AdaptiveTone) -> (shift: [Double], wide: [Double], softShift: [Double], narrow: [Double]) {
        func unit(_ value: Double, _ low: Double) -> Double { min(max(value, low), 100) / 100 }
        let dynamic = unit(tone.dynamicBrightness, -100)
        let whites = unit(tone.amplifyWhites, 0)
        let blacks = unit(tone.amplifyBlacks, 0)
        let soft = unit(tone.softContrast, -100)
        var shift = [Double](repeating: 0, count: 9), wide = shift, softShift = shift, narrow = shift
        func add(_ target: inout [Double], _ curve: [Double], _ amount: Double) {
            for i in 0..<9 { target[i] += curve[i] * amount }
        }
        add(&shift, dynamic >= 0 ? AdaptiveCurves.dynamicUpShift : AdaptiveCurves.dynamicDownShift, abs(dynamic))
        add(&wide, dynamic >= 0 ? AdaptiveCurves.dynamicUpLocal : AdaptiveCurves.dynamicDownLocal, abs(dynamic))
        add(&shift, AdaptiveCurves.whitesShift, whites)
        add(&wide, AdaptiveCurves.whitesLocal, whites)
        add(&shift, AdaptiveCurves.blacksShift, blacks)
        add(&wide, AdaptiveCurves.blacksLocal, blacks)
        add(&softShift, soft >= 0 ? AdaptiveCurves.softUpShift : AdaptiveCurves.softDownShift, abs(soft))
        add(&narrow, soft >= 0 ? AdaptiveCurves.softUpLocal : AdaptiveCurves.softDownLocal, abs(soft))
        return (shift, wide, softShift, narrow)
    }

    /// A Gaussian blur whose surroundings are the picture mirrored at its
    /// border, as the fit's were. Repeating the border pixel instead lets a
    /// bright or dark rim (a window frame, a scan's edge) stand for
    /// everything outside, and at these widths that moved the measuring
    /// chart's base by up to 100 levels in the corners.
    func mirroredBlur(_ image: CIImage, sigma: Double) -> CIImage {
        guard sigma > 0.01 else { return image }
        let e = image.extent
        // Three sigmas each way is all a Gaussian reads; never more than
        // one picture, which is as far as the mirror goes.
        let reach = min(CGFloat(sigma * 3).rounded(.up), e.width, e.height)
        let bounds = CIVector(x: e.minX, y: e.minY, z: e.maxX, w: e.maxY)
        let padded = kernels.mirrorBorder.apply(
            extent: e.insetBy(dx: -reach, dy: -reach), roiCallback: { _, _ in e }, image: image,
            arguments: [bounds]) ?? image
        return padded.clampedToExtent().applyingGaussianBlur(sigma: sigma).cropped(to: e)
    }

    /// The adaptive tone stage. The blurs are made on the small twin of the
    /// picture as it left the optics (`origin`, or the half-scale `basis`
    /// above fit), never on the full frame; `develop` is the base's
    /// pointwise develop when this runs inside a layer.
    func adaptiveTone(_ image: CIImage, _ tone: EditRecipe.AdaptiveTone, origin: CIImage?, basis: CIImage?,
                      small precomputedSmall: CIImage? = nil, cacheIntermediates: Bool = true,
                      develop: ((CIImage) -> CIImage)? = nil) -> CIImage {
        let extent = image.extent
        let full = basis ?? origin ?? image
        let factor = min(Self.proxyLongEdge / Double(max(full.extent.width, full.extent.height, 1)), 1)
        var small = precomputedSmall ?? makeSmall(full, cache: cacheIntermediates)
        small = develop?(small) ?? small
        let whole = small.extent
        guard let luma = kernels.structureLuma.apply(extent: whole, arguments: [small]) else { return image }
        let long = Double(max(luma.extent.width, luma.extent.height))
        let curves = Self.adaptiveCurves(tone)
        // Back to the picture's size by the reduction's own factor, not by
        // the two extents: the copy lost a fraction of a pixel above.
        let back = Double(extent.width) / (Double(full.extent.width) * factor)
        func enlarged(_ blurred: CIImage) -> CIImage {
            let cached = cacheIntermediates ? blurred.insertingIntermediate(cache: true) : blurred
            return cached.clampedToExtent()
                .transformed(by: CGAffineTransform(scaleX: back, y: back)).cropped(to: extent)
        }
        func used(_ curve: [Double]) -> Bool { curve.contains { $0 != 0 } }
        // A blur nobody reads is not made: its curve is zero, so any image does.
        let wide = used(curves.wide) ? enlarged(mirroredBlur(luma, sigma: Self.adaptiveWide * long)) : image
        let narrow = used(curves.narrow) ? enlarged(mirroredBlur(luma, sigma: Self.adaptiveNarrow * long)) : image
        // The picture without its fine texture, for reading the curves at
        // (see the kernel). Only the wide group reads it.
        var near = image, spread = image
        if used(curves.shift) || used(curves.wide) {
            let blurred = mirroredBlur(luma, sigma: Self.adaptiveNear * long)
            near = enlarged(blurred)
            // Where an edge is near (see the kernel).
            if let squared = kernels.adaptiveSpread.apply(extent: whole, arguments: [luma, blurred]) {
                spread = enlarged(mirroredBlur(squared, sigma: 2 * Self.adaptiveNear * long))
            }
        }
        func vectors(_ c: [Double]) -> [CIVector] {
            [CIVector(x: c[1], y: c[2], z: c[3], w: c[4]), CIVector(x: c[5], y: c[6], z: c[7], w: 0)]
        }
        return kernels.adaptiveTone.apply(
            extent: extent,
            arguments: [image, wide, narrow, near, spread] + vectors(curves.shift) + vectors(curves.wide)
                + vectors(curves.softShift) + vectors(curves.narrow) + [Self.adaptiveTextureLimit]) ?? image
    }
}
