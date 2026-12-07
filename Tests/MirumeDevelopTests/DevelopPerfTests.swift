import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation
import ImageIO
import MirumeCore
import Testing
@testable import MirumeDevelop

@Suite("Develop performance and caching")
struct DevelopPerfTests {
    static let context = CIContext(options: [.cacheIntermediates: false])

    private func renderRGBAf(_ image: CIImage, bounds: CGRect? = nil) -> [Float] {
        let rect = (bounds ?? image.extent).integral
        let w = Int(rect.width), h = Int(rect.height)
        var out = [Float](repeating: 0, count: w * h * 4)
        out.withUnsafeMutableBytes { buf in
            if let base = buf.baseAddress {
                Self.context.render(image, toBitmap: base, rowBytes: w * 16, bounds: rect,
                                    format: .RGBAf, colorSpace: nil)
            }
        }
        return out
    }

    private func renderSRGB8(_ image: CIImage, bounds: CGRect? = nil) -> [UInt8] {
        let rect = (bounds ?? image.extent).integral
        let w = Int(rect.width), h = Int(rect.height)
        let space = CGColorSpace(name: CGColorSpace.sRGB)!
        var out = [UInt8](repeating: 0, count: w * h * 4)
        out.withUnsafeMutableBytes { buf in
            if let base = buf.baseAddress {
                Self.context.render(image, toBitmap: base, rowBytes: w * 4, bounds: rect,
                                    format: .RGBA8, colorSpace: space)
            }
        }
        return out
    }

    private func gradientSource(width: Int = 256, height: Int = 192) -> DevelopSource {
        let filter = CIFilter.linearGradient()
        filter.point0 = .zero
        filter.point1 = CGPoint(x: width, y: height)
        filter.color0 = CIColor(red: 0.12, green: 0.25, blue: 0.65)
        filter.color1 = CIColor(red: 0.92, green: 0.58, blue: 0.15)
        let image = filter.outputImage!.cropped(to: CGRect(x: 0, y: 0, width: width, height: height))
        return DevelopSource(stillImage: image)
    }

    // MARK: - 1. ToneLUT & ColorLUT caching

    @Test("ToneLUT.image returns identical CIImage instance on cache hit and matches pixel values")
    func toneLUTCacheIdentityAndPixels() throws {
        var levels = EditRecipe.Levels()
        levels.rgb.inputBlack = 0.05
        levels.rgb.midtone = 1.25
        var curves = EditRecipe.Curves()
        curves.rgb = [.init(0, 0), .init(0.5, 0.62), .init(1, 1)]

        let first = try #require(ToneLUT.image(levels: levels, curves: curves, beyond: (false, false)))
        let second = try #require(ToneLUT.image(levels: levels, curves: curves, beyond: (false, false)))
        #expect(first === second)

        let beyond = try #require(ToneLUT.image(levels: levels, curves: curves, beyond: (true, true)))
        #expect(beyond !== first)
        let beyondAgain = try #require(ToneLUT.image(levels: levels, curves: curves, beyond: (true, true)))
        #expect(beyond === beyondAgain)

        // Spot-check midpoint value against direct evaluation.
        let pixels = renderRGBAf(first)
        let midIdx = 512
        let x = Double(midIdx) / Double(ToneLUT.size - 1)
        let leveled = ToneLUT.apply(levels.rgb, to: x)
        let expected = Float(MonotoneCurve(curves.rgb).value(at: leveled))
        #expect(abs(pixels[midIdx * 4] - expected) < 1e-4)
        #expect(abs(pixels[midIdx * 4 + 1] - expected) < 1e-4)
        #expect(abs(pixels[midIdx * 4 + 2] - expected) < 1e-4)
    }

    @Test("ColorLUT.image returns identical CIImage instance on cache hit and matches band/mono weights")
    func colorLUTCacheIdentityAndPixels() throws {
        var editor = EditRecipe.ColorEditor()
        editor[.red] = .init(hue: 15, saturation: 30, lightness: -10)
        editor[.blue] = .init(hue: -20, saturation: -25, lightness: 12)
        var bw = EditRecipe.BlackAndWhite()
        bw.isEnabled = true
        bw.red = 40
        bw.blue = -30

        let first = try #require(ColorLUT.image(editor: editor, blackAndWhite: bw))
        let second = try #require(ColorLUT.image(editor: editor, blackAndWhite: bw))
        #expect(first === second)

        var editor2 = editor
        editor2[.green] = .init(hue: 5, saturation: 10, lightness: 0)
        let other = try #require(ColorLUT.image(editor: editor2, blackAndWhite: bw))
        #expect(other !== first)

        // Verify red band peak column and B&W red channel sensitivity.
        // Note: `CIContext.render(toBitmap:)` writes rows top-down, so CI y = 1
        // (Row 1: B&W) is bitmap row 0 and CI y = 0 (Row 0: HSL) is bitmap row 1.
        let pixels = renderRGBAf(first)
        let redHue = Int(EditRecipe.ColorEditor.Band.red.hue.rounded()) % 360
        let r0 = (ColorLUT.width + redHue) * 4
        let decodedHue = (Double(pixels[r0]) * 2 - 1) * 60
        let decodedSat = (Double(pixels[r0 + 1]) * 2 - 1) * 100
        let decodedLight = (Double(pixels[r0 + 2]) * 2 - 1) * 100
        #expect(abs(decodedHue - 15) < 1.5)
        #expect(abs(decodedSat - 30) < 1.5)
        #expect(abs(decodedLight - (-10)) < 1.5)

        // Row 1 (CI y = 1 → bitmap row 0) holds B&W sensitivity at red primary (hue 29°).
        let r1 = 29 * 4
        let decodedMono = (Double(pixels[r1]) * 2 - 1) * 100
        #expect(abs(decodedMono - 40) < 0.5)
    }

    // MARK: - 2. Incremental BrushRaster

    @Test("Incremental BrushRaster.mask is pixel-identical to full rasterization across strokes and eraser")
    func incrementalBrushRasterMatchesFull() {
        let frame = CGSize(width: 400, height: 300)
        let s1Points: [NormalizedPoint] = [
            .init(x: 0.15, y: 0.2), .init(x: 0.22, y: 0.24), .init(x: 0.35, y: 0.31),
            .init(x: 0.48, y: 0.40), .init(x: 0.62, y: 0.36),
        ]
        let s1Pressures: [Double] = [0.3, 0.5, 0.85, 0.9, 0.4]

        let s2Points: [NormalizedPoint] = [
            .init(x: 0.60, y: 0.20), .init(x: 0.50, y: 0.38), .init(x: 0.38, y: 0.58),
            .init(x: 0.25, y: 0.72),
        ]

        let eraserPoints: [NormalizedPoint] = [
            .init(x: 0.30, y: 0.28), .init(x: 0.42, y: 0.36), .init(x: 0.52, y: 0.42),
        ]

        BrushRaster.clearCache()

        // Simulate interactive point-by-point painting of stroke 1 (with pressure).
        var strokes: [EditRecipe.BrushStrokes.Stroke] = []
        for count in 1...s1Points.count {
            let partial = EditRecipe.BrushStrokes.Stroke(
                points: Array(s1Points.prefix(count)), radius: 0.04, hardness: 45, flow: 65,
                isEraser: false, pressures: Array(s1Pressures.prefix(count)),
                pressureSizes: true, pressureFlows: true)
            strokes = [partial]
            _ = BrushRaster.mask(.init(strokes: strokes), frame: frame)
        }
        let afterStroke1 = BrushRaster.mask(.init(strokes: strokes), frame: frame)

        // Start stroke 2 (mouse stroke) and extend point-by-point.
        let committedStroke1 = strokes[0]
        for count in 1...s2Points.count {
            let partial = EditRecipe.BrushStrokes.Stroke(
                points: Array(s2Points.prefix(count)), radius: 0.035, hardness: 75, flow: 80)
            strokes = [committedStroke1, partial]
            _ = BrushRaster.mask(.init(strokes: strokes), frame: frame)
        }

        // Start stroke 3 (eraser) and extend point-by-point.
        let committedPrefix = strokes
        var incrementalImage = CIImage.empty()
        for count in 1...eraserPoints.count {
            let partial = EditRecipe.BrushStrokes.Stroke(
                points: Array(eraserPoints.prefix(count)), radius: 0.03, hardness: 30, flow: 70,
                isEraser: true)
            strokes = committedPrefix + [partial]
            incrementalImage = BrushRaster.mask(.init(strokes: strokes), frame: frame)
        }

        // Undo back to stroke 1 should hit the committed cache with identical instance!
        let undoStroke1 = BrushRaster.mask(.init(strokes: [committedStroke1]), frame: frame)
        #expect(undoStroke1 === afterStroke1)

        let incrementalPixels = renderRGBAf(incrementalImage, bounds: CGRect(origin: .zero, size: frame))

        // Clear cache and rasterize the exact same final strokes from scratch in one shot.
        BrushRaster.clearCache()
        let fullImage = BrushRaster.mask(.init(strokes: strokes), frame: frame)
        let fullPixels = renderRGBAf(fullImage, bounds: CGRect(origin: .zero, size: frame))

        #expect(incrementalPixels.count == fullPixels.count)
        var maxDiff: Float = 0
        var nonZero = 0
        for i in stride(from: 0, to: fullPixels.count, by: 4) {
            let d = abs(incrementalPixels[i] - fullPixels[i])
            if d > maxDiff { maxDiff = d }
            if fullPixels[i] > 0.01 { nonZero += 1 }
        }
        #expect(nonZero > 100)
        #expect(maxDiff < 1e-6, "Incremental brush diverged from full rasterization by \(maxDiff)")
    }

    // MARK: - 3. DevelopEngine Cache Cut 3, Video non-caching path, Monochrome fine-only

    @Test("DevelopEngine Cache Cut 3 and cacheIntermediates: false produce identical pixels")
    func developEngineCacheCut3AndVideoPathEquivalence() {
        let source = gradientSource(width: 240, height: 180)
        var recipe = EditRecipe()
        var exposure = EditRecipe.Exposure()
        exposure.exposure = 0.4
        exposure.contrast = 18
        exposure.brightness = 5
        exposure.saturation = 12
        recipe.exposure = exposure
        var hdr = EditRecipe.HighDynamicRange()
        hdr.highlights = -25
        hdr.shadows = 30
        hdr.whites = 10
        hdr.blacks = -5
        recipe.highDynamicRange = hdr
        var vignette = EditRecipe.Vignette()
        vignette.amount = -35
        vignette.midpoint = 45
        vignette.roundness = 0
        vignette.feather = 60
        recipe.vignette = vignette
        var grain = EditRecipe.Grain()
        grain.amount = 25
        grain.granularity = 40
        grain.kind = .film
        recipe.grain = grain
        var burn = EditRecipe.BurnEdges()
        burn.top.strength = 20
        burn.bottom.strength = 15
        burn.left.strength = 10
        burn.right.strength = 10
        recipe.burnEdges = burn
        var protection = EditRecipe.TonalityProtection()
        protection.shadows = 35
        protection.highlights = 40
        recipe.protection = protection
        var adaptive = EditRecipe.AdaptiveTone()
        adaptive.dynamicBrightness = 25
        adaptive.softContrast = 20
        recipe.adaptiveTone = adaptive
        var mono = EditRecipe.Monochrome()
        mono.fineStructure = 45
        recipe.monochrome = mono

        let engine = DevelopEngine()
        let cached = engine.render(source, recipe: recipe, scale: 1, grainSeed: 42, cacheIntermediates: true)
        let uncached = engine.render(source, recipe: recipe, scale: 1, grainSeed: 42, cacheIntermediates: false)

        #expect(cached.image.extent == uncached.image.extent)
        let a = renderSRGB8(cached.image)
        let b = renderSRGB8(uncached.image)
        #expect(a.count == b.count)
        var maxDiff = 0
        for i in 0..<a.count {
            let d = abs(Int(a[i]) - Int(b[i]))
            if d > maxDiff { maxDiff = d }
        }
        #expect(maxDiff <= 1, "Cached and non-cached renders differed by \(maxDiff)")
    }

    @Test("Fine-structure-only monochrome path modifies textured image without broad structure")
    func fineStructureOnlyPath() {
        let w = 128, h = 128
        var bytes = [UInt8](repeating: 255, count: w * h * 4)
        for y in 0..<h {
            for x in 0..<w {
                let ripple = ((x / 2 + y / 2) % 2 == 0) ? 140 : 116
                let i = (y * w + x) * 4
                bytes[i] = UInt8(ripple)
                bytes[i + 1] = UInt8(ripple)
                bytes[i + 2] = UInt8(ripple)
            }
        }
        let sRGB = CGColorSpace(name: CGColorSpace.sRGB)!
        let input = CIImage(bitmapData: Data(bytes), bytesPerRow: w * 4,
                            size: CGSize(width: w, height: h), format: .RGBA8, colorSpace: sRGB)
        let source = DevelopSource(stillImage: input)
        let engine = DevelopEngine()

        let base = renderSRGB8(engine.render(source, recipe: EditRecipe(), scale: 1).image)
        var fineRecipe = EditRecipe()
        var mono = EditRecipe.Monochrome()
        mono.fineStructure = 80
        fineRecipe.monochrome = mono
        let fine = renderSRGB8(engine.render(source, recipe: fineRecipe, scale: 1).image)

        var maxDelta = 0
        for i in stride(from: 0, to: base.count, by: 4) {
            maxDelta = max(maxDelta, abs(Int(fine[i]) - Int(base[i])))
        }
        #expect(maxDelta > 5, "Expected fineStructure to enhance fine checker texture, maxDelta=\(maxDelta)")
    }

    @Test("VideoRecipeBox.snapshot reads recipe and correctsLog consistently")
    func videoRecipeBoxSnapshot() {
        let box = VideoRecipeBox()
        box.setViewerCorrects(false)
        #expect(box.snapshot().correctsLog == false)

        var recipe = EditRecipe()
        var base = EditRecipe.BaseCharacteristics()
        base.logInterpretation = .corrected
        recipe.base = base
        var exposure = EditRecipe.Exposure()
        exposure.exposure = 0.75
        recipe.exposure = exposure
        box.set(recipe)
        let snap = box.snapshot()
        #expect(snap.correctsLog == true)
        #expect(snap.recipe.exposure?.exposure == 0.75)

        base.logInterpretation = .asRecorded
        recipe.base = base
        box.set(recipe)
        #expect(box.snapshot().correctsLog == false)
    }

    // MARK: - 4. DevelopSource preferLoadedScale & ExportRenderer

    @Test("DevelopSource preferLoadedScale reuses already-loaded RAW decoder without opening new scale")
    func developSourcePreferLoadedScale() throws {
        let dng = SyntheticDNG.make(width: 1024, height: 768)
        let source = try DevelopSource(rawData: dng, identifierHint: "dng")

        // Load fit scale (0.5) so filters holds [0.5, 1.0].
        let fit = source.image(scale: 0.5, recipe: EditRecipe(), preferLoadedScale: false)
        #expect(fit.applied == 0.5)
        #expect(source.loadedRAWScales == [0.5, 1.0])

        // Request a small thumbnail/probe scale (0.125) with preferLoadedScale: true.
        let small = source.image(scale: 0.125, recipe: EditRecipe(), preferLoadedScale: true)
        #expect(abs(small.applied - 0.125) < 1e-6)
        #expect(abs(small.image.extent.width - 128) <= 1)
        #expect(abs(small.image.extent.height - 96) <= 1)
        // Must NOT have opened a 0.125 decoder or evicted 0.5 or 1.0.
        #expect(source.loadedRAWScales == [0.5, 1.0])

        // Engine renderJPEG (default preferLoadedScale: true) also must not evict live scales.
        let jpeg = try #require(DevelopEngine().renderJPEG(source, recipe: EditRecipe(), longEdge: 128))
        #expect(jpeg.pixelWidth == 128)
        #expect(source.loadedRAWScales == [0.5, 1.0])
    }

    @Test("ExportRenderer single-materialization HDR HEIF and two-step export match single-step render")
    func exportRendererTwoStepAndHDRAndStreaming() throws {
        // 1. HDR gain map via single-materialization path + two-step API equivalence.
        let linear = CGColorSpace(name: CGColorSpace.extendedLinearSRGB)!
        let hdrImage = CIImage(color: CIColor(red: 2.8, green: 2.2, blue: 1.8, colorSpace: linear)!)
            .cropped(to: CGRect(x: 0, y: 0, width: 128, height: 96))
        let hdrSource = DevelopSource(stillImage: hdrImage)

        var hdrOptions = ExportOptions()
        hdrOptions.format = .heif10HDR(quality: 0.85)
        hdrOptions.colorSpace = .displayP3

        let singleHDR = try ExportRenderer.render(source: hdrSource, recipe: EditRecipe(), options: hdrOptions)
        let developedHDR = try ExportRenderer.developForExport(source: hdrSource, recipe: EditRecipe(), maxScale: 1)
        let twoStepHDR = try ExportRenderer.encode(developedHDR, options: hdrOptions)

        #expect(singleHDR.pixelWidth == 128 && singleHDR.pixelHeight == 96)
        #expect(twoStepHDR.pixelWidth == 128 && twoStepHDR.pixelHeight == 96)

        for data in [singleHDR.data, twoStepHDR.data] {
            let reader = try #require(CGImageSourceCreateWithData(data as CFData, nil))
            let iso = CGImageSourceCopyAuxiliaryDataInfoAtIndex(reader, 0, kCGImageAuxiliaryDataTypeISOGainMap)
            let apple = CGImageSourceCopyAuxiliaryDataInfoAtIndex(reader, 0, kCGImageAuxiliaryDataTypeHDRGainMap)
            #expect(iso != nil || apple != nil, "HDR HEIF must retain gain map")
        }

        // 2. Two-step multi-preset reuse matches single-step render (PNG + resized JPEG + framed TIFF16).
        let source = gradientSource(width: 200, height: 150)
        var recipe = EditRecipe()
        var exposure = EditRecipe.Exposure()
        exposure.exposure = 0.3
        exposure.contrast = 15
        exposure.saturation = 10
        recipe.exposure = exposure

        var presetFull = ExportOptions(format: .png, size: .original, colorSpace: .sRGB)
        presetFull.metadata = .none
        var presetSmall = ExportOptions(format: .tiff8, size: .longEdge(100), colorSpace: .displayP3)
        presetSmall.frame = .init(width: 5, shade: .white)
        presetSmall.metadata = .none

        let maxScale = ExportRenderer.maxDevelopScale(source: source, recipe: recipe,
                                                      for: [presetFull, presetSmall])
        #expect(abs(maxScale - 1.0) < 1e-6)
        let developed = try ExportRenderer.developForExport(source: source, recipe: recipe, maxScale: maxScale)

        for preset in [presetFull, presetSmall] {
            let oneStep = try ExportRenderer.render(source: source, recipe: recipe, options: preset)
            let twoStep = try ExportRenderer.encode(developed, options: preset)
            #expect(oneStep.pixelWidth == twoStep.pixelWidth)
            #expect(oneStep.pixelHeight == twoStep.pixelHeight)

            let imgA = try #require(CIImage(data: oneStep.data))
            let imgB = try #require(CIImage(data: twoStep.data))
            let pxA = renderSRGB8(imgA)
            let pxB = renderSRGB8(imgB)
            #expect(pxA.count == pxB.count)
            var maxDiff = 0
            for i in 0..<pxA.count {
                maxDiff = max(maxDiff, abs(Int(pxA[i]) - Int(pxB[i])))
            }
            #expect(maxDiff <= 2, "Two-step export diverged from single-step for \(preset.format) by \(maxDiff)")
        }

        // 3. Streaming file write (`to url:`) for TIFF8, TIFF16, PNG, JPEG produces valid alpha-free files.
        let tempDir = FileManager.default.temporaryDirectory
        for format in [ExportOptions.Format.tiff8, .tiff16, .png, .jpeg(quality: 0.9)] {
            var opts = ExportOptions(format: format, size: .longEdge(100), colorSpace: .sRGB)
            opts.metadata = .none
            let url = tempDir.appendingPathComponent("export-stream-\(UUID().uuidString).\(format.fileExtension)")
            defer { try? FileManager.default.removeItem(at: url) }

            let dims = try ExportRenderer.encode(developed, options: opts, to: url)
            #expect(dims.pixelWidth == 100 && dims.pixelHeight == 75)

            let reader = try #require(CGImageSourceCreateWithURL(url as CFURL, nil))
            let props = try #require(CGImageSourceCopyPropertiesAtIndex(reader, 0, nil) as? [String: Any])
            #expect(props[kCGImagePropertyPixelWidth as String] as? Int == 100)
            #expect(props[kCGImagePropertyPixelHeight as String] as? Int == 75)
            if case .jpeg = format {} else {
                #expect(props[kCGImagePropertyHasAlpha as String] as? Bool != true)
            }
            #expect(CGImageSourceCreateImageAtIndex(reader, 0, nil) != nil)
        }
    }
}
