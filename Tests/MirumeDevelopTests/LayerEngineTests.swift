import CoreImage
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

/// Layers through the real graph, on synthetic pictures.
@Suite("Layer engine")
struct LayerEngineTests {
    let helper = DetailOpticsTests()
    let engine = DevelopEngine()

    func flat(_ v: Float, _ w: Int = 300, _ h: Int = 200) -> CIImage {
        helper.make(w, h) { _, _ in SIMD3(v, v, v) }
    }

    func render(_ image: CIImage, scale: Double = 1, _ edit: (inout EditRecipe) -> Void) -> DetailOpticsTests.Pixels {
        helper.render(image, scale: scale, edit)
    }

    /// A layer over the left half (a hard-ish linear ramp across the middle).
    func leftHalf() -> EditRecipe.Mask {
        .init(components: [.init(.linear(.init(start: .init(x: 0.45, y: 0.5), end: .init(x: 0.55, y: 0.5))))])
    }

    func exposure(_ stops: Double) -> EditRecipe {
        var r = EditRecipe()
        r.exposure = .init()
        r.exposure?.exposure = stops
        return r
    }

    @Test("A full-mask layer equals the same adjustment on the base")
    func fullMask() {
        let image = flat(0.1)
        let viaBase = render(image) { $0.exposure = .init(); $0.exposure?.exposure = 1 }
        let viaLayer = render(image) {
            $0.layers = [.init(name: "all", mask: .init(components: [.init(.full)]), adjustments: self.exposure(1))]
        }
        #expect(helper.maxDifference(viaBase, viaLayer) < 2e-3, "\(helper.maxDifference(viaBase, viaLayer))")
        #expect(abs(viaLayer.luma(150, 100) - 0.2) < 3e-3)
    }

    @Test("A gradient mask applies the layer on its side only")
    func gradient() {
        let out = render(flat(0.1)) {
            $0.layers = [.init(name: "left", mask: self.leftHalf(), adjustments: self.exposure(1))]
        }
        #expect(abs(out.luma(20, 100) - 0.2) < 3e-3, "inside: \(out.luma(20, 100))")
        #expect(abs(out.luma(280, 100) - 0.1) < 3e-3, "outside: \(out.luma(280, 100))")
    }

    @Test("Opacity blends between the base and the layer; off or zero changes nothing")
    func opacity() {
        func with(_ edit: (inout EditRecipe.Layer) -> Void) -> Float {
            var layer = EditRecipe.Layer(name: "l", mask: .init(components: [.init(.full)]), adjustments: exposure(1))
            edit(&layer)
            return render(flat(0.1)) { $0.layers = [layer] }.luma(150, 100)
        }
        #expect(abs(with { $0.opacity = 50 } - 0.15) < 3e-3)
        #expect(abs(with { $0.opacity = 0 } - 0.1) < 1e-3)
        #expect(abs(with { $0.isEnabled = false } - 0.1) < 1e-3)
    }

    @Test("Layers apply in order, each over the one before")
    func order() {
        var up = EditRecipe.Layer(name: "up", mask: .init(components: [.init(.full)]), adjustments: exposure(1))
        let down = EditRecipe.Layer(name: "down", mask: .init(components: [.init(.full)]), adjustments: exposure(-1))
        up.opacity = 100
        let out = render(flat(0.1)) { $0.layers = [up, down] }
        #expect(abs(out.luma(150, 100) - 0.1) < 4e-3, "+1 then −1 EV: \(out.luma(150, 100))")
    }

    @Test("A layer sees the base edit: its exposure stacks on the base's")
    func stacksOnBase() {
        let out = render(flat(0.1)) {
            $0.exposure = .init(); $0.exposure?.exposure = 1
            $0.layers = [.init(name: "l", mask: .init(components: [.init(.full)]), adjustments: self.exposure(1))]
        }
        #expect(abs(out.luma(150, 100) - 0.4) < 6e-3, "\(out.luma(150, 100))")
    }

    @Test("Luminance range selects the bright half; colour range selects red and not green")
    func ranges() {
        let halves = helper.make(300, 200) { x, _ in x < 150 ? SIMD3(0.04, 0.04, 0.04) : SIMD3(0.6, 0.6, 0.6) }
        var bright = EditRecipe.Layer(name: "bright", mask: .init(components: [
            .init(.luminanceRange(.init(low: 0.5, high: 1, softness: 0.05)))]), adjustments: exposure(1))
        bright.opacity = 100
        let out = render(halves) { $0.layers = [bright] }
        #expect(abs(out.luma(20, 100) - 0.04) < 2e-3, "dark stays: \(out.luma(20, 100))")
        #expect(out.luma(280, 100) > 0.9, "bright doubles: \(out.luma(280, 100))")

        let colours = helper.make(300, 200) { x, _ in x < 150 ? SIMD3(0.5, 0.05, 0.05) : SIMD3(0.05, 0.45, 0.05) }
        let red = EditRecipe.Layer(name: "red", mask: .init(components: [
            .init(.colorRange(.init(hue: 29, width: 40, smoothness: 20)))]), adjustments: exposure(-2))
        let coloured = render(colours) { $0.layers = [red] }
        #expect(coloured[20, 100].x < 0.2, "red darkened: \(coloured[20, 100])")
        #expect(abs(coloured[280, 100].y - 0.45) < 5e-3, "green untouched: \(coloured[280, 100])")
    }

    @Test("Smoothing removes the middle band and keeps texture in proportion")
    func smoothing() {
        let skin = helper.make(400, 300) { x, y in
            // Radii are fractions of the long edge: on 400 px the middle band
            // is a few pixels, the fine band a pixel or two.
            let blotch = 0.04 * sin(Float(x) / 1.4) * cos(Float(y) / 1.4)
            let pores = 0.02 * sin(Float(x) * 2.8) * sin(Float(y) * 2.9)
            let v = 0.35 + blotch + pores
            return SIMD3(v, v * 0.8, v * 0.7)
        }
        func spread(_ amount: Double, _ texture: Double) -> Float {
            var s = EditRecipe(); s.smoothing = .init(amount: amount, texture: texture)
            let layer = EditRecipe.Layer(name: "s", mask: .init(components: [.init(.full)]), adjustments: s)
            let out = render(skin) { $0.layers = [layer] }
            return helper.variance(out, x: 40..<360, y: 40..<260) { $0.luma($1, $2) }
        }
        let plain = spread(0.0001, 50)
        let smooth = spread(100, 0)
        let textured = spread(100, 100)
        #expect(smooth < plain * 0.5, "\(smooth) vs \(plain)")
        #expect(textured > smooth, "texture keeps detail: \(textured) vs \(smooth)")
    }

    @Test("A layer's HDR lifts shadows only under its mask")
    func layerHDR() {
        let dark = helper.make(400, 300) { _, y in
            let v: Float = y < 150 ? 0.02 : 0.02
            return SIMD3(v, v, v)
        }
        var shadows = EditRecipe()
        shadows.highDynamicRange = .init()
        shadows.highDynamicRange?.shadows = 80
        let layer = EditRecipe.Layer(
            name: "lift",
            mask: .init(components: [.init(.linear(.init(start: .init(x: 0.5, y: 0.0), end: .init(x: 0.5, y: 0.5))))]),
            adjustments: shadows)
        let out = render(dark) { $0.layers = [layer] }
        #expect(out.luma(200, 20) > 0.03, "lifted under the mask: \(out.luma(200, 20))")
        #expect(abs(out.luma(200, 280) - 0.02) < 1.5e-3, "untouched outside: \(out.luma(200, 280))")
    }

    @Test("Clone copies the picture from the offset into the mask")
    func clone() {
        // A bright dot at (100, 100); a disc layer at (200, 100) cloning from
        // 100 px to the left.
        let image = helper.make(300, 200) { x, y in
            hypot(Float(x - 100), Float(y - 100)) < 10 ? SIMD3(0.9, 0.9, 0.9) : SIMD3(0.2, 0.2, 0.2)
        }
        var layer = EditRecipe.Layer(name: "clone", mask: .init(components: [
            .init(.radial(.init(center: .init(x: 200.0 / 300, y: 0.5), radiusX: 20.0 / 300, radiusY: 20.0 / 300, feather: 20)))]))
        layer.retouch = .init(mode: .clone, offset: .init(x: -100.0 / 300, y: 0))
        let out = render(image) { $0.layers = [layer] }
        #expect(out.luma(200, 100) > 0.8, "copied: \(out.luma(200, 100))")
        #expect(abs(out.luma(100, 100) - 0.9) < 0.02, "source intact")
        #expect(abs(out.luma(250, 150) - 0.2) < 0.01, "outside the mask")
    }

    @Test("Heal brings the source's texture but the target's own tone")
    func heal() {
        // Dark left half with texture (the source); bright right half,
        // plain (the target's surroundings).
        let image = helper.make(400, 200) { x, y in
            let texture = 0.04 * sin(Float(x) * 1.3) * sin(Float(y) * 1.1)
            return x < 200 ? SIMD3(0.15 + texture, 0.15 + texture, 0.15 + texture) : SIMD3(0.55, 0.55, 0.55)
        }
        func layer(_ mode: EditRecipe.Retouch.Mode) -> EditRecipe.Layer {
            var l = EditRecipe.Layer(name: "r", mask: .init(components: [
                .init(.radial(.init(center: .init(x: 300.0 / 400, y: 0.5), radiusX: 12.0 / 400, radiusY: 12.0 / 400, feather: 30)))]))
            l.retouch = .init(mode: mode, offset: .init(x: -150.0 / 400, y: 0))
            return l
        }
        func stats(_ p: DetailOpticsTests.Pixels) -> (mean: Float, sd: Float) {
            var values: [Float] = []
            for y in 94..<106 { for x in 294..<306 { values.append(p.luma(x, y)) } }
            let mean = values.reduce(0, +) / Float(values.count)
            let sd = (values.reduce(0) { $0 + ($1 - mean) * ($1 - mean) } / Float(values.count)).squareRoot()
            return (mean, sd)
        }
        let cloned = stats(render(image) { $0.layers = [layer(.clone)] })
        let healed = stats(render(image) { $0.layers = [layer(.heal)] })
        #expect(abs(cloned.mean - 0.15) < 0.03, "a clone carries the source's tone: \(cloned.mean)")
        #expect(abs(healed.mean - 0.55) < 0.06, "a heal keeps the target's tone: \(healed.mean)")
        #expect(healed.sd > 0.01, "and the source's texture: \(healed.sd)")
    }

    @Test("A small mask is bounded; a gradient, an inverted or an AI mask is not")
    func bounds() {
        let extent = CGRect(x: 0, y: 0, width: 600, height: 400)
        let spot = EditRecipe.Mask(components: [.init(.radial(.init(
            center: .init(x: 0.5, y: 0.5), radiusX: 0.05, radiusY: 0.05, feather: 50)))])
        let box = MaskBuilder.bounds(spot, extent: extent)
        #expect(box != nil)
        #expect(box.map { $0.width < 100 && $0.contains(CGPoint(x: 300, y: 200)) } == true, "\(String(describing: box))")
        let brush = EditRecipe.Mask(components: [.init(.brush(.init(strokes: [
            .init(points: [.init(x: 0.2, y: 0.2), .init(x: 0.3, y: 0.2)], radius: 0.02)])))])
        #expect(MaskBuilder.bounds(brush, extent: extent).map { $0.maxX < 300 } == true)
        let gradient = EditRecipe.Mask(components: [.init(.linear(.init(start: .init(x: 0, y: 0), end: .init(x: 1, y: 1))))])
        #expect(MaskBuilder.bounds(gradient, extent: extent) == nil)
        let inverted = EditRecipe.Mask(components: [.init(spot.components[0].shape, isInverted: true)])
        #expect(MaskBuilder.bounds(inverted, extent: extent) == nil)
        let both = EditRecipe.Mask(components: spot.components + [.init(.full, mode: .subtract)])
        #expect(MaskBuilder.bounds(both, extent: extent) != nil, "subtracting keeps the bound")
    }

    @Test("An AI mask's box is taken once, grown a little, and empty when nothing is selected")
    func aiBox() {
        // 100 × 50 mask, a block at x 20..<40, y 10..<20 (from the top).
        let rows = (0..<50).map { y -> [UInt8] in (0..<100).map { x in (20..<40).contains(x) && (10..<20).contains(y) ? 255 : 0 } }
        let data = Data(rows.flatMap { $0 })
        let provider = CGDataProvider(data: data as CFData)
        let cg = provider.flatMap {
            CGImage(width: 100, height: 50, bitsPerComponent: 8, bitsPerPixel: 8, bytesPerRow: 100,
                    space: CGColorSpaceCreateDeviceGray(), bitmapInfo: CGBitmapInfo(rawValue: 0),
                    provider: $0, decode: nil, shouldInterpolate: false, intent: .defaultIntent)
        }
        guard let cg else { Issue.record("no image"); return }
        let box = AIMaskStore.box(of: CIImage(cgImage: cg), grow: 4)
        #expect(abs(box.minX - 0.16) < 0.011 && abs(box.maxX - 0.44) < 0.011, "x: \(box)")
        #expect(abs(box.minY - 0.12) < 0.021 && abs(box.maxY - 0.48) < 0.021, "y (from the top): \(box)")
        let nothing = AIMaskStore.box(of: CIImage(color: .black).cropped(to: CGRect(x: 0, y: 0, width: 40, height: 40)))
        #expect(nothing == .zero)
    }

    @Test("Subject, face and unready Vision masks feed the layer's bounds")
    func visionBounds() {
        let source = DevelopSource(stillImage: flat(0.3, 600, 400))
        let extent = CGRect(x: 0, y: 0, width: 600, height: 400)

        // Not ready yet: black, so the layer has nothing to do.
        let subject = EditRecipe.Mask(components: [.init(.subject)])
        #expect(MaskBuilder.bounds(subject, extent: extent, source: source, lens: nil) == .zero)
        // Without a source the shape cannot say: unbounded, as before.
        #expect(MaskBuilder.bounds(subject, extent: extent) == nil)

        // A stored mask: a block in the upper-left quarter.
        let block = CIImage(color: .white).cropped(to: CGRect(x: 10, y: 30, width: 20, height: 10))
            .composited(over: CIImage(color: .black).cropped(to: CGRect(x: 0, y: 0, width: 100, height: 50)))
        AIMaskStore.shared.store(block, source: source, shape: .subject, lens: nil)
        let stored = MaskBuilder.bounds(subject, extent: extent, source: source, lens: nil)
        #expect(stored != nil)
        // x 10…30 of 100 → 60…180 px, grown by 4 of 100 (24 px) a side; y 30…40
        // of 50 (up) → 240…320 px, grown by 4 of 50 (32 px).
        #expect(stored.map { $0.minX < 60 && $0.minX > 20 && $0.maxX > 180 && $0.maxX < 230
                && $0.minY > 190 && $0.minY < 240 && $0.maxY > 320 && $0.maxY < 380 } == true,
                "\(String(describing: stored))")

        // A face: eyes only are a small box inside the face.
        let eyeBand = [CGPoint(x: 0.40, y: 0.40), CGPoint(x: 0.47, y: 0.39), CGPoint(x: 0.47, y: 0.42), CGPoint(x: 0.40, y: 0.42)]
        let other = [CGPoint(x: 0.53, y: 0.40), CGPoint(x: 0.60, y: 0.39), CGPoint(x: 0.60, y: 0.42), CGPoint(x: 0.53, y: 0.42)]
        let face = FaceMaskStore.Face(
            bounds: CGRect(x: 0.35, y: 0.2, width: 0.3, height: 0.5),
            leftEye: eyeBand, rightEye: other, leftBrow: [], rightBrow: [], outerLips: [], innerLips: [],
            leftPupil: nil, rightPupil: nil)
        FaceMaskStore.shared.setFaces([face], size: CGSize(width: 600, height: 400), for: source, lens: nil)
        let eyes = EditRecipe.Mask(components: [.init(.face(.init(part: .eyes)))])
        let box = MaskBuilder.bounds(eyes, extent: extent, source: source, lens: nil)
        #expect(box.map { $0.width < 600 * 0.3 && $0.height < 400 * 0.15 && $0.minX < 600 * 0.40 && $0.maxX > 600 * 0.60 } == true,
                "\(String(describing: box))")
        // Skin is the face's box, grown.
        let skin = MaskBuilder.bounds(.init(components: [.init(.face(.init(part: .skin)))]), extent: extent,
                                      source: source, lens: nil)
        #expect(skin.map { $0.width > 600 * 0.3 && $0.height > 400 * 0.5 } == true, "\(String(describing: skin))")
        // A face index that does not exist selects nothing.
        let missing = MaskBuilder.bounds(.init(components: [.init(.face(.init(part: .eyes, face: 3)))]),
                                         extent: extent, source: source, lens: nil)
        #expect(missing == .zero)
    }

    @Test("A bounded layer gives the same picture as the same mask unbounded")
    func boundedMatches() {
        let image = helper.make(600, 400) { x, y in
            let g = 0.1 + 0.4 * Float(x) / 600 + 0.05 * sin(Float(y) / 11)
            return SIMD3(g, g * 0.9, g * 0.8)
        }
        var adjustments = EditRecipe()
        adjustments.exposure = .init(); adjustments.exposure?.exposure = 1
        adjustments.clarity = .init(); adjustments.clarity?.clarity = 40
        let spot = EditRecipe.Mask(components: [.init(.radial(.init(
            center: .init(x: 0.4, y: 0.5), radiusX: 0.08, radiusY: 0.06, feather: 40)))])
        // An AI component with nothing behind it adds nothing, and makes the
        // mask unbounded: the same pixels through the full-frame path.
        let unbounded = EditRecipe.Mask(components: spot.components + [.init(.subject)])
        #expect(MaskBuilder.bounds(spot, extent: CGRect(x: 0, y: 0, width: 600, height: 400)) != nil)
        #expect(MaskBuilder.bounds(unbounded, extent: CGRect(x: 0, y: 0, width: 600, height: 400)) == nil)
        func run(_ mask: EditRecipe.Mask, opacity: Double) -> DetailOpticsTests.Pixels {
            var layer = EditRecipe.Layer(name: "s", mask: mask, adjustments: adjustments)
            layer.opacity = opacity
            return render(image) { $0.layers = [layer] }
        }
        for opacity in [100.0, 60] {
            let a = run(spot, opacity: opacity), b = run(unbounded, opacity: opacity)
            #expect(helper.maxDifference(a, b) < 2e-3, "opacity \(opacity): \(helper.maxDifference(a, b))")
        }
        let plain = render(image) { _ in }
        let bounded = run(spot, opacity: 100)
        #expect(abs(bounded.luma(20, 20) - plain.luma(20, 20)) < 1e-4, "outside is the picture")
        #expect(bounded.luma(240, 200) > plain.luma(240, 200) + 0.05, "inside is lifted")
    }

    @Test("Show Mask lines up with the developed picture, geometry applied")
    func maskImageFollowsGeometry() {
        let image = flat(0.3, 400, 300)
        var recipe = EditRecipe()
        recipe.geometry = .init()
        recipe.geometry?.flipHorizontal = true
        let layer = EditRecipe.Layer(name: "left", mask: .init(components: [
            .init(.linear(.init(start: .init(x: 0.2, y: 0.5), end: .init(x: 0.3, y: 0.5))))]), adjustments: exposure(1))
        recipe.layers = [layer]
        let mask = engine.maskImage(for: layer, source: DevelopSource(stillImage: image), recipe: recipe, scale: 1)
        let pixels = helper.read(mask.image)
        #expect(pixels.width == 400 && pixels.height == 300)
        // Painted on the left, the picture is flipped: it shows on the right.
        #expect(pixels.luma(380, 150) > 0.95, "right: \(pixels.luma(380, 150))")
        #expect(pixels.luma(20, 150) < 0.05, "left: \(pixels.luma(20, 150))")
    }

    @Test("Show Mask measures a range on the picture as the layers see it")
    func maskImageRange() {
        let halves = helper.make(300, 200) { x, _ in x < 150 ? SIMD3(0.04, 0.04, 0.04) : SIMD3(0.6, 0.6, 0.6) }
        let layer = EditRecipe.Layer(name: "bright", mask: .init(components: [
            .init(.luminanceRange(.init(low: 0.5, high: 1, softness: 0.05)))]), adjustments: exposure(1))
        let mask = engine.maskImage(for: layer, source: DevelopSource(stillImage: halves), recipe: EditRecipe(), scale: 1)
        let pixels = helper.read(mask.image)
        #expect(pixels.luma(20, 100) < 0.05 && pixels.luma(280, 100) > 0.95)
    }

    @Test("Fit and 100% agree for a layer")
    func scaleConsistency() {
        let image = helper.make(800, 600) { x, y in
            let g = 0.1 + 0.3 * Float(x) / 800 + 0.05 * sin(Float(y) / 40)
            return SIMD3(g, g, g)
        }
        var l = EditRecipe()
        l.exposure = .init(); l.exposure?.exposure = 0.8
        l.clarity = .init(); l.clarity?.clarity = 50
        let layer = EditRecipe.Layer(name: "l", mask: .init(components: [
            .init(.radial(.init(center: .init(x: 0.5, y: 0.5), radiusX: 0.3, radiusY: 0.2, feather: 60)))]), adjustments: l)
        let edit: (inout EditRecipe) -> Void = { $0.layers = [layer] }
        let half = render(image, scale: 0.5, edit)
        let none = render(image, scale: 0.5) { _ in }
        let developed = engine.render(DevelopSource(stillImage: image), recipe: { var r = EditRecipe(); edit(&r); return r }(), scale: 1).image
        let down = CIFilterLanczos.scaled(developed, 0.5)
        let full = helper.read(down)
        let effect = helper.meanDifference(half, none)
        #expect(effect > 0.005, "the layer does something: \(effect)")
        #expect(helper.meanDifference(half, full) < effect * 0.25,
                "fit drifts \(helper.meanDifference(half, full)) against \(effect)")
    }
}

enum CIFilterLanczos {
    static func scaled(_ image: CIImage, _ factor: Double) -> CIImage {
        let filter = CIFilter.lanczosScaleTransform()
        filter.inputImage = image
        filter.scale = Float(factor)
        filter.aspectRatio = 1
        let out = filter.outputImage ?? image
        return out.cropped(to: CGRect(x: 0, y: 0, width: (image.extent.width * factor).rounded(),
                                      height: (image.extent.height * factor).rounded()))
    }
}
