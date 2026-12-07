import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation
import MirumeCore

/// A layer's mask as an image, for the engine to blend the layer through.
///
/// Built in mask space (the source's oriented frame, before any recipe
/// geometry) at the render's scale, which is exactly where layers run in the
/// graph, after optics and before geometry. Grey levels in RGB (all three
/// channels equal), alpha 1: white is the full effect.
///
/// Built-in filters, plus `KernelLibrary.rangeMask` for colour and luminance
/// ranges (a colour kernel of its own Metal string).
public enum MaskBuilder {
    /// - Parameters:
    ///   - frame: the oriented frame at scale 1 (`DevelopSource.orientedSize`).
    ///   - scale: the render's scale; the result's extent is `frame × scale`.
    ///   - picture: the picture at render scale that colour and luminance
    ///     ranges are measured on (the layers' input); without it they select
    ///     nothing.
    ///   - original: the picture as it left the optics, before any edit:
    ///     what a gradient's tone and colour selectivity compares, so that
    ///     a selection does not move while the picture is being toned, and
    ///     colour can be told apart on a picture turned black and white.
    public static func image(_ mask: EditRecipe.Mask, source: DevelopSource, lens: EditRecipe.LensCorrection?,
                             scale: Double, picture: CIImage? = nil, original: CIImage? = nil) -> CIImage {
        let frame = source.orientedSize
        let extent = CGRect(x: 0, y: 0, width: (frame.width * scale).rounded(), height: (frame.height * scale).rounded())
        var combined: CIImage?
        for component in mask.components {
            var shape = image(component.shape, source: source, lens: lens, frame: frame, scale: scale, extent: extent,
                              picture: picture, original: original)
            // Each component softens on its own before it meets the others,
            // so a soft brush and a sharp subject can share a layer.
            if component.feather > 0 { shape = feathered(shape, component.feather, extent: extent) }
            if component.isInverted { shape = invert(shape, extent: extent) }
            guard let current = combined else {
                // The first component starts from nothing, whatever its mode,
                // except that subtracting or intersecting nothing is nothing.
                combined = component.mode == .add ? shape : black(extent)
                continue
            }
            switch component.mode {
            case .add: combined = composite(CIFilter.maximumCompositing(), shape, current, extent)
            case .intersect: combined = composite(CIFilter.multiplyCompositing(), shape, current, extent)
            case .subtract: combined = composite(CIFilter.multiplyCompositing(), invert(shape, extent: extent), current, extent)
            }
        }
        var result = combined ?? black(extent)
        if mask.feather > 0 { result = feathered(result, mask.feather, extent: extent) }
        return result
    }

    /// A feather of 100 is a blur of 4% of the long edge.
    static func featherSigma(_ feather: Double, long: Double) -> Double {
        feather / 100 * 0.04 * long
    }

    private static func feathered(_ image: CIImage, _ feather: Double, extent: CGRect) -> CIImage {
        let sigma = featherSigma(feather, long: Double(max(extent.width, extent.height)))
        return image.clampedToExtent().applyingGaussianBlur(sigma: sigma).cropped(to: extent)
    }

    static func image(_ shape: EditRecipe.MaskShape, source: DevelopSource, lens: EditRecipe.LensCorrection?,
                      frame: CGSize, scale: Double, extent: CGRect, picture: CIImage? = nil,
                      original: CIImage? = nil) -> CIImage {
        let long = Double(max(extent.width, extent.height))
        /// Normalised, top-left → pixels at render scale, bottom-left.
        func pixel(_ p: NormalizedPoint) -> CGPoint {
            CGPoint(x: p.x * extent.width, y: (1 - p.y) * extent.height)
        }
        switch shape {
        case .full:
            return white(extent)
        case .brush(let strokes):
            return grey(BrushRaster.mask(strokes, frame: frame)
                .transformed(by: CGAffineTransform(scaleX: scale, y: scale)), extent: extent)
        case .linear(let gradient):
            let filter = CIFilter.linearGradient()
            filter.point0 = pixel(gradient.start)
            filter.point1 = pixel(gradient.end)
            filter.color0 = .white
            filter.color1 = .black
            let ramp = (filter.outputImage ?? black(extent)).cropped(to: extent)
            return selective(ramp, at: gradient.start, tone: gradient.tone, color: gradient.color,
                             picture: original ?? picture, extent: extent)
        case .radial(let gradient) where gradient.falloff == .bell:
            let rx = max(gradient.radiusX * long, 1), ry = max(gradient.radiusY * long, 1)
            let c = pixel(gradient.center)
            let (a, p) = bellShape(feather: gradient.feather)
            // Clockwise on screen is negative in Core Image's y-up space.
            let turn = -gradient.angle * .pi / 180
            let bell = KernelLibrary.shared.bellMask.apply(extent: extent, arguments: [
                white(extent), CIVector(x: c.x, y: c.y, z: cos(turn), w: sin(turn)),
                CIVector(x: 1 / rx, y: 1 / ry, z: a, w: p),
            ]) ?? black(extent)
            return selective(bell, at: gradient.center, tone: gradient.tone, color: gradient.color,
                             picture: original ?? picture, extent: extent)
        case .radial(let gradient):
            // A circle of radius X, squashed to Y and turned: an ellipse.
            let rx = max(gradient.radiusX * long, 1), ry = max(gradient.radiusY * long, 1)
            let feather = min(max(gradient.feather / 100, 0), 1)
            let filter = CIFilter.radialGradient()
            filter.center = .zero
            filter.radius0 = Float(rx * (1 - feather))
            filter.radius1 = Float(rx)
            filter.color0 = .white
            filter.color1 = .black
            let c = pixel(gradient.center)
            // Clockwise on screen is negative in Core Image's y-up space.
            let transform = CGAffineTransform(scaleX: 1, y: ry / rx)
                .concatenating(CGAffineTransform(rotationAngle: -gradient.angle * .pi / 180))
                .concatenating(CGAffineTransform(translationX: c.x, y: c.y))
            let disc = (filter.outputImage ?? black(extent)).transformed(by: transform).cropped(to: extent)
            return selective(disc, at: gradient.center, tone: gradient.tone, color: gradient.color,
                             picture: original ?? picture, extent: extent)
        case .subject, .people, .select:
            guard let mask = AIMaskStore.shared.mask(for: source, shape: shape, lens: lens) else { return black(extent) }
            return grey(mask.transformed(by: CGAffineTransform(scaleX: scale, y: scale)), extent: extent)
        case .colorRange(let range):
            guard let picture else { return black(extent) }
            return rangeMask(picture, extent: extent,
                             CIVector(x: 0, y: range.hue, z: range.width, w: range.smoothness))
        case .luminanceRange(let range):
            guard let picture else { return black(extent) }
            return rangeMask(picture, extent: extent,
                             CIVector(x: 1, y: range.low, z: range.high, w: range.softness))
        case .face:
            // Face parts come from the landmark store (portrait retouching).
            return FaceMaskStore.shared.mask(for: source, shape: shape, lens: lens)
                .map { grey($0.transformed(by: CGAffineTransform(scaleX: scale, y: scale)), extent: extent) }
                ?? black(extent)
        }
    }

    // MARK: - Control points

    /// The bell's half-distance and steepness for a feather: the measured
    /// bell at 100, steeper towards 0, where it is a disc that ends at the
    /// radius (Silver Efex, feathering 0: 0.91 just inside, 0.08 just outside).
    static func bellShape(feather: Double) -> (a: Double, p: Double) {
        let f = min(max(feather / 100, 0), 1)
        return (1 + 0.068 * f, 2.95 / max(f, 0.07))
    }

    /// Tone selectivity as the kernel takes it: the distance (display scale
    /// 0…1) at which the weight is half, and the exponent. Fitted to Silver
    /// Efex's two measured settings: at 50 half the weight is 87 levels
    /// away (0.96 at 13, 0.89 at 26, 0.72 at 51, 0.55 at 77), at 100 it is
    /// 13 levels away (0.17 at 26, 0.04 at 51).
    static func toneSelectivity(_ value: Double) -> (half: Double, exponent: Double) {
        let s = min(max(value / 100, 0), 1)
        return (exp(6.36 - 3.79 * s) / 255, 1.17 + 1.13 * s)
    }

    /// Colour selectivity: the colour distance (length of the difference of
    /// the display channels' offsets from their mean) at half weight: 0.16
    /// at 50, where a saturated colour beside a grey keeps about a tenth and
    /// a pale one half (measured: 0.07 to 0.32, rose 0.52), 0.01 at 100,
    /// where a pale one keeps nothing.
    static func colorSelectivity(_ value: Double) -> Double {
        let s = min(max(value / 100, 0), 1)
        return exp(0.94 - 5.54 * s)
    }

    /// How much of the reference is averaged, around the point: 0.4% of the
    /// long edge each way, so noise under the point does not move the
    /// selection and a render at fit and one at 100% read the same patch.
    static let referenceReach = 0.004

    /// `shape` × how like the picture under `point` each pixel is. Without a
    /// picture, or with both selectivities at zero, the shape itself.
    static func selective(_ shape: CIImage, at point: NormalizedPoint, tone: Double, color: Double,
                          picture: CIImage?, extent: CGRect) -> CIImage {
        guard tone > 0 || color > 0, let picture else { return shape }
        let fitted = picture.extent == extent ? picture : picture.clampedToExtent().cropped(to: extent)
        let reach = max(referenceReach * Double(max(extent.width, extent.height)), 1)
        let centre = CGPoint(x: min(max(point.x, 0), 1) * extent.width, y: (1 - min(max(point.y, 0), 1)) * extent.height)
        let patch = CGRect(x: centre.x - reach, y: centre.y - reach, width: 2 * reach, height: 2 * reach)
            .intersection(extent)
        guard !patch.isEmpty else { return shape }
        let average = CIFilter.areaAverage()
        average.inputImage = fitted
        average.extent = patch
        guard let averaged = average.outputImage else { return shape }
        let reference = DevelopEngine.stretch(averaged, to: extent)
        let t = toneSelectivity(tone)
        // Below 10 a selectivity fades in, so that 0 is exactly none.
        let like = KernelLibrary.shared.similarityMask.apply(extent: extent, arguments: [
            fitted, reference, CIVector(x: t.half, y: t.exponent, z: colorSelectivity(color), w: 0),
            CIVector(x: min(max(tone / 10, 0), 1), y: min(max(color / 10, 0), 1)),
        ]) ?? white(extent)
        return composite(CIFilter.multiplyCompositing(), like, shape, extent)
    }

    // MARK: - Bounds

    /// A box, in pixels of the render (origin bottom-left) outside which the
    /// mask is certainly zero, or nil when it cannot be said cheaply: a
    /// linear gradient, a full or inverted component, anything from Vision.
    /// Radial gradients and brush strokes are bounded; adds take the union,
    /// subtracts keep what is there, intersects take the overlap, and a
    /// feather grows it by what the blur reaches.
    ///
    /// `source` and `lens` let the Vision-backed shapes (subject, people,
    /// select, face parts) say where they are; a mask that is not ready yet
    /// is black, so its box is empty.
    public static func bounds(_ mask: EditRecipe.Mask, extent: CGRect, source: DevelopSource? = nil,
                              lens: EditRecipe.LensCorrection? = nil) -> CGRect? {
        let long = Double(max(extent.width, extent.height))
        var box: CGRect?
        var started = false
        for component in mask.components {
            var shape = shapeBounds(component, extent: extent, long: long, source: source, lens: lens)
            // A feathered component reaches as far as its blur; an empty one
            // stays empty rather than growing into a box at the origin.
            if component.feather > 0, let box = shape, !box.isEmpty {
                let reach = 3 * featherSigma(component.feather, long: long)
                shape = box.insetBy(dx: -reach, dy: -reach)
            }
            if !started {
                started = true
                // Subtracting or intersecting nothing is nothing, as the
                // builder has it: the starting mask is black.
                if component.mode != .add { box = CGRect.zero; continue }
                guard let shape else { return nil }
                box = shape
                continue
            }
            switch component.mode {
            case .add:
                guard let shape, let current = box else { return nil }
                // An empty shape (a mask not ready, or selecting nothing)
                // adds nothing: a zero rect must not pull the union to 0,0.
                if shape.isEmpty { break }
                box = current.isEmpty ? shape : current.union(shape)
            case .subtract:
                break
            case .intersect:
                if let shape, let current = box {
                    box = shape.isEmpty ? CGRect.zero : current.intersection(shape)
                }
            }
        }
        guard var result = box, !result.isEmpty else { return CGRect.zero }
        if mask.feather > 0 {
            let reach = 3 * featherSigma(mask.feather, long: long)
            result = result.insetBy(dx: -reach, dy: -reach)
        }
        return result.insetBy(dx: -2, dy: -2).intersection(extent)
    }

    private static func shapeBounds(_ component: EditRecipe.MaskComponent, extent: CGRect, long: Double,
                                    source: DevelopSource?, lens: EditRecipe.LensCorrection?) -> CGRect? {
        if component.isInverted { return nil }
        func pixel(_ p: NormalizedPoint) -> CGPoint {
            CGPoint(x: p.x * extent.width, y: (1 - p.y) * extent.height)
        }
        switch component.shape {
        case .radial(let gradient):
            let c = pixel(gradient.center)
            let rx = max(gradient.radiusX * long, 1), ry = max(gradient.radiusY * long, 1)
            let t = gradient.angle * .pi / 180
            // The bell has a tail: 0.02 of the weight at four radii.
            let tail = gradient.falloff == .bell ? 1 + 3 * min(max(gradient.feather / 100, 0), 1) : 1
            let hx = tail * (rx * rx * cos(t) * cos(t) + ry * ry * sin(t) * sin(t)).squareRoot()
            let hy = tail * (rx * rx * sin(t) * sin(t) + ry * ry * cos(t) * cos(t)).squareRoot()
            return CGRect(x: c.x - hx, y: c.y - hy, width: 2 * hx, height: 2 * hy)
        case .brush(let brush):
            var box: CGRect?
            for stroke in brush.strokes where !stroke.isEraser && !stroke.points.isEmpty {
                let r = max(stroke.radius * long, 0.75) + 1
                for point in stroke.points {
                    let c = pixel(point)
                    let dab = CGRect(x: c.x - r, y: c.y - r, width: 2 * r, height: 2 * r)
                    box = box.map { $0.union(dab) } ?? dab
                }
            }
            return box ?? CGRect.zero
        case .subject, .people, .select:
            guard let source else { return nil }
            return pixels(AIMaskStore.shared.bounds(for: source, shape: component.shape, lens: lens), extent)
        case .face:
            guard let source else { return nil }
            return pixels(FaceMaskStore.shared.bounds(for: source, shape: component.shape, lens: lens), extent)
        default:
            return nil
        }
    }

    /// A normalised, top-left box → pixels of the render, bottom-left.
    private static func pixels(_ box: CGRect, _ extent: CGRect) -> CGRect {
        guard !box.isEmpty else { return .zero }
        return CGRect(x: box.minX * extent.width, y: (1 - box.maxY) * extent.height,
                      width: box.width * extent.width, height: box.height * extent.height)
    }

    // MARK: - Pieces

    /// The range kernel on the picture, laid exactly over `extent`.
    static func rangeMask(_ picture: CIImage, extent: CGRect, _ parameters: CIVector) -> CIImage {
        let fitted = picture.extent == extent ? picture : picture.clampedToExtent().cropped(to: extent)
        return KernelLibrary.shared.rangeMask.apply(extent: extent, arguments: [fitted, parameters]) ?? black(extent)
    }

    static func white(_ extent: CGRect) -> CIImage { CIImage(color: .white).cropped(to: extent) }
    static func black(_ extent: CGRect) -> CIImage { CIImage(color: .black).cropped(to: extent) }

    /// A one-channel mask (red, as Vision and the brush give it) as grey,
    /// opaque, covering exactly the extent.
    static func grey(_ mask: CIImage, extent: CGRect) -> CIImage {
        guard !mask.extent.isEmpty else { return black(extent) }
        let matrix = CIFilter.colorMatrix()
        matrix.inputImage = mask
        matrix.rVector = CIVector(x: 1, y: 0, z: 0, w: 0)
        matrix.gVector = CIVector(x: 1, y: 0, z: 0, w: 0)
        matrix.bVector = CIVector(x: 1, y: 0, z: 0, w: 0)
        matrix.aVector = CIVector(x: 0, y: 0, z: 0, w: 0)
        matrix.biasVector = CIVector(x: 0, y: 0, z: 0, w: 1)
        return (matrix.outputImage ?? mask).clampedToExtent().cropped(to: extent)
    }

    static func invert(_ image: CIImage, extent: CGRect) -> CIImage {
        let filter = CIFilter.colorInvert()
        filter.inputImage = image
        return (filter.outputImage ?? image).cropped(to: extent)
    }

    static func composite(_ filter: some CIFilter & CICompositeOperation, _ top: CIImage, _ bottom: CIImage,
                          _ extent: CGRect) -> CIImage {
        filter.inputImage = top
        filter.backgroundImage = bottom
        return (filter.outputImage ?? bottom).cropped(to: extent)
    }
}
