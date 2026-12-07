import AppKit
import CoreImage
import MirumeCore
import MirumeDevelop
import Vision

/// Capture One's two "auto" buttons. Both read the decoded source off the
/// main actor and write one undo step; neither touches a file.
extension DevelopModel {
    /// Levels the horizon: Vision finds it on a ~1024 px render of the
    /// oriented picture, and its angle becomes the straighten angle. The crop
    /// is left nil, so the engine uses the inscribed rectangle.
    ///
    /// Detection runs on the picture after quarter turns and flips, which is
    /// the frame the straighten angle is applied in, so a flipped picture
    /// needs no sign change.
    func autoStraighten() async {
        guard canEditTarget, let source else { return }
        var probe = EditRecipe()
        if let geometry = recipe.geometry {
            var oriented = EditRecipe.Geometry()
            oriented.quarterTurns = geometry.quarterTurns
            oriented.flipHorizontal = geometry.flipHorizontal
            oriented.flipVertical = geometry.flipVertical
            probe.geometry = oriented
        }
        let degrees = await Self.detectHorizon(in: source, recipe: probe)
        guard self.source === source, self.canEditTarget else { return }
        guard let degrees else {
            NSSound.beep()
            return
        }
        // Already level: nothing to add, but clear a stale angle.
        let angle = abs(degrees) < 0.1 ? 0 : (min(max(degrees, -45), 45) * 100).rounded() / 100
        guard (recipe.geometry?.angle ?? 0) != angle else { return }
        apply(String(localized: "Auto Straighten")) { recipe in
            var next = recipe.geometry ?? .init()
            next.angle = angle
            next.crop = nil
            recipe.geometry = next
        }
    }

    /// Easy's Auto under Light: exposure, contrast, highlights and shadows,
    /// as one undo step "Auto Light". For a RAW it aims at the camera's own
    /// rendering (the preview embedded in the file); for anything else it
    /// only keeps the ends of the range off white and black (`AutoLight`).
    /// Never touches noise reduction, sharpening or white balance. Clips
    /// are not measured yet, so they get a beep.
    func autoLight() async {
        guard canEditTarget else { return }
        guard !isVideo, let source, let context = DevelopRenderWorker.context else {
            NSSound.beep()
            return
        }
        let recipe = self.recipe
        let solved = await Self.solveAutoLight(source: source, recipe: recipe, context: context)
        guard self.source === source, self.canEditTarget else { return }
        guard let solved else {
            NSSound.beep()
            return
        }
        apply(String(localized: "Auto Light")) { $0 = solved.applied(to: $0) }
    }

    /// Gray world: the whole developed picture is the sample, so the balance
    /// that makes its average neutral.
    func autoWhiteBalance() async {
        guard canEditTarget, let source, let context = DevelopRenderWorker.context else { return }
        let recipe = self.recipe
        let picked = await Self.solveAutoWhiteBalance(source: source, recipe: recipe, context: context)
        guard self.source === source, self.canEditTarget else { return }
        guard let picked else {
            NSSound.beep()
            return
        }
        apply(String(localized: "Auto White Balance")) { $0.whiteBalance = picked }
    }

    // MARK: - Off the main actor

    /// The clockwise straighten angle in degrees, or nil when Vision finds
    /// no horizon.
    ///
    /// Vision's observation is the rotation that levels the horizon in a
    /// y-up frame (measured: a horizon drawn 5° anticlockwise reports
    /// −4.875°); the recipe's angle is clockwise positive, so it is negated.
    @concurrent
    private static func detectHorizon(in source: DevelopSource, recipe: EditRecipe) async -> Double? {
        let start = ContinuousClock.now
        defer { Trace.note("develop auto straighten \(Trace.ms(since: start))") }
        let long = max(source.orientedSize.width, source.orientedSize.height)
        guard long > 0 else { return nil }
        let developed = DevelopEngine().render(source, recipe: recipe, scale: min(1024 / Double(long), 1),
                                               cacheIntermediates: false, preferLoadedScale: true)
        guard let image = DevelopEngine.encodeContext.createCGImage(
            developed.image, from: developed.image.extent, format: .RGBA8,
            colorSpace: CGColorSpace(name: CGColorSpace.sRGB)
        ) else { return nil }
        guard let horizon = try? await DetectHorizonRequest().perform(on: image) else { return nil }
        let t = horizon.transform
        return -atan2(t.b, t.a) * 180 / .pi
    }

    @concurrent
    private static func solveAutoLight(source: DevelopSource, recipe: EditRecipe,
                                       context: CIContext) async -> AutoLight.Result? {
        let start = ContinuousClock.now
        defer { Trace.note("develop auto light \(Trace.ms(since: start))") }
        let target = AutoLight.target(for: source, context: context)
        return AutoLight.solve(source: source, recipe: recipe, target: target, context: context)
    }

    @concurrent
    private static func solveAutoWhiteBalance(source: DevelopSource, recipe: EditRecipe,
                                              context: CIContext) async -> EditRecipe.WhiteBalance? {
        let start = ContinuousClock.now
        defer { Trace.note("develop auto white balance \(Trace.ms(since: start))") }
        let output = GeometryMath.outputSize(recipe.normalized.geometry, input: source.orientedSize)
        let long = max(output.width, output.height)
        guard long > 0 else { return nil }
        return WhiteBalancePicker.neutral(
            at: CGPoint(x: output.width / 2, y: output.height / 2), radius: long / 2,
            source: source, recipe: recipe, context: context)
    }
}
