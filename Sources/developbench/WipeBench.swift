import CoreImage
import Foundation
import MirumeCore
import MirumeDevelop
import Metal

// developbench --wipe — the compare wipe's divider-drag cost, the question
// behind the user's "too slow" (2026-10-13). A divider drag changes only the
// divider; the canvas's current design still pays a full engine.render per
// tick (setCompare → requestFrame → render). This measures three per-tick
// designs at fit and at 100%, plus the one-time costs each adds:
//
//   A   today — every tick a full engine.render, composite, two-region render
//   A2  reuse the last lazy CIImage (Core Image's intermediate cache carries
//       the demosaic) — no engine.render, no new memory, but the graph stays
//       live between ticks
//   B   materialized edited frame (a second snapshot beside the original's)
//
// The two-region render reproduces the canvas's wipe exactly: the original's
// strip planned alone left of the divider, the edited picture right of it,
// each task waiting for the GPU like the live path does. What it does not
// reproduce is the app's per-frame extras (nextDrawable, the histogram
// probe) — those are constant across the three designs.

func wipeBench(_ options: Options, renderer: Renderer) {
    guard let url = options.files.first,
          let data = try? Data(contentsOf: url),
          let source = try? DevelopSource(rawData: data, identifierHint: url.pathExtension) else {
        print("no RAW given (pass a path, or --debug-library for the Debug fixtures)")
        return
    }
    let engine = DevelopEngine()
    let native = source.orientedSize
    let fit = min(options.viewport.width / native.width,
                  options.viewport.height / native.height, 1)
    print("\n== \(url.lastPathComponent)  native \(Int(native.width))×\(Int(native.height))  "
        + "fit \(String(format: "%.3f", fit))  ticks \(options.iterations)")

    // Compare requires a non-identity recipe; nothing exotic, just enough to
    // keep the engine honest.
    var recipe = EditRecipe()
    recipe.exposure = .init()
    recipe.exposure?.exposure = 0.35
    recipe.exposure?.contrast = 15
    let original = EditRecipe()

    let texture = renderer.texture
    let workingSpace = CGColorSpace(name: CGColorSpace.extendedLinearSRGB)

    /// The canvas's two-region wipe: left = the original's strip, right = the
    /// edited picture, one task each, both waited on.
    func twoRegions(_ left: CIImage, _ right: CIImage, divider: Double) throws -> Double {
        let destination = CIRenderDestination(mtlTexture: texture, commandBuffer: nil)
        destination.colorSpace = CGColorSpace(name: CGColorSpace.extendedLinearDisplayP3)
        let bounds = CGRect(x: 0, y: 0, width: texture.width, height: texture.height)
        let cut = (divider * bounds.width).rounded(.down)
        let leftRegion = CGRect(x: 0, y: 0, width: cut, height: bounds.height)
        let rightRegion = CGRect(x: cut, y: 0, width: bounds.width - cut, height: bounds.height)
        let ground = CIImage(color: .clear).cropped(to: bounds)
        let (_, elapsed) = try time {
            let leftTask = try renderer.context.startTask(
                toRender: left.composited(over: ground), from: leftRegion,
                to: destination, at: leftRegion.origin)
            let rightTask = try renderer.context.startTask(
                toRender: right.composited(over: ground), from: rightRegion,
                to: destination, at: rightRegion.origin)
            try leftTask.waitUntilCompleted()
            try rightTask.waitUntilCompleted()
        }
        return elapsed
    }

    /// The wipe composite for one tick, in document space — the canvas's own
    /// geometry (`fitted`/`covers` are public for exactly this), then placed
    /// onto the texture's origin the way the canvas's `place` does.
    func tick(edited: CIImage, snapshot: CIImage, divider: Double) throws -> (CIImage, CIImage) {
        let extent = edited.extent
        let fitted = CompareCompositor.fitted(original: snapshot, onto: extent)
        let cut = extent.minX + divider * extent.width
        let strip = fitted.cropped(to: CGRect(x: extent.minX, y: extent.minY,
                                              width: cut - extent.minX, height: extent.height))
        let left = CompareCompositor.covers(fitted: fitted, extent: extent)
            ? strip
            : strip.composited(over: edited)
        return (origin(left), origin(edited))
    }

    for (label, scale) in [("fit", fit), ("100%", 1.0)] {
        // The snapshot, as the canvas bakes it: identity recipe, this scale,
        // materialized once per source.
        let renderedOriginal = engine.render(source, recipe: original, scale: min(fit, scale))
        let (snapshotCG, snapMS) = time {
            renderer.context.createCGImage(renderedOriginal.image, from: renderedOriginal.image.extent,
                                           format: .RGBAh, colorSpace: workingSpace)
        }
        guard let snapshotCG else { print("   \(label): snapshot bake failed"); continue }
        let snapshot = CIImage(cgImage: snapshotCG)
        print("   \(label)  snapshot bake \(String(format: "%.1f", snapMS)) ms  "
            + "\(snapshotCG.width)×\(snapshotCG.height)")

        // A — today: a full develop on every tick.
        var a: [Double] = []
        for i in 0..<options.iterations {
            let divider = 0.1 + 0.8 * Double(i) / max(Double(options.iterations - 1), 1)
            let (_, t) = (try? time {
                let developed = engine.render(source, recipe: recipe, scale: scale)
                let (left, right) = try tick(edited: developed.image, snapshot: snapshot, divider: divider)
                return try twoRegions(left, right, divider: divider)
            }) ?? ((Double.nan, Double.nan))
            if !t.isNaN { a.append(t) }
        }
        print("   A  engine.render per tick   \(summary(a))")

        // A2 — the last lazy CIImage reused, Core Image's intermediate cache
        // carrying the demosaic between ticks.
        let developed = engine.render(source, recipe: recipe, scale: scale)
        if label == "fit" {
            _ = try? twoRegions(origin(developed.image), origin(developed.image), divider: 0.5)
        }
        var a2: [Double] = []
        for i in 0..<options.iterations {
            let divider = 0.1 + 0.8 * Double(i) / max(Double(options.iterations - 1), 1)
            let (_, t) = (try? time {
                let (left, right) = try tick(edited: developed.image, snapshot: snapshot, divider: divider)
                return try twoRegions(left, right, divider: divider)
            }) ?? ((Double.nan, Double.nan))
            if !t.isNaN { a2.append(t) }
        }
        print("   A2 lazy CIImage reused      \(summary(a2))")

        // B — the edited frame materialized once (a second snapshot), ticks
        // compositing cached pixels only.
        let (editedCG, matMS) = time {
            renderer.context.createCGImage(developed.image, from: developed.image.extent,
                                           format: .RGBAh, colorSpace: workingSpace)
        }
        guard let editedCG else { print("   \(label): edited materialize failed"); continue }
        let cached = CIImage(cgImage: editedCG)
        var b: [Double] = []
        for i in 0..<options.iterations {
            let divider = 0.1 + 0.8 * Double(i) / max(Double(options.iterations - 1), 1)
            let (_, t) = (try? time {
                let (left, right) = try tick(edited: cached, snapshot: snapshot, divider: divider)
                return try twoRegions(left, right, divider: divider)
            }) ?? ((Double.nan, Double.nan))
            if !t.isNaN { b.append(t) }
        }
        print("   B  materialized edit cache  \(summary(b))   (bake \(String(format: "%.1f", matMS)) ms once)")
        print(String(format: "   footprint %.0f MB, peak %.0f MB", footprintMB(), peakFootprintMB()))
        renderer.context.clearCaches()
    }
}