import CoreGraphics
import CoreImage
import Foundation
import MirumeCore

/// One candidate interpretation produced by Match a Look.
public struct LookMatchTake: Sendable, Identifiable {
    public let kind: LookMatchTakeKind
    /// Complete ready-to-apply recipe (anchor + matched native tools + optional
    /// inline 60-float smooth 3D residual).
    public let recipe: EditRecipe
    /// True when this take includes a smooth 33³ display-sRGB colour finish.
    public var usesSmoothLUT: Bool { recipe.lookMatch?.isEffective == true }
    public var id: LookMatchTakeKind { kind }

    public init(kind: LookMatchTakeKind, recipe: EditRecipe) {
        self.kind = kind
        self.recipe = recipe
    }
}

/// The three live Takes produced from a single reference image, held in memory
/// until the user commits one Take (discarding the others) or cancels.
public struct LookMatchProposal: Sendable {
    public let referenceName: String
    /// 256 px sRGB thumbnail for UI display.
    public let referenceThumbnail: CGImage
    /// 512 px sRGB copy of the reference image so saving a matched look needs no re-decode.
    public let referenceImage: CGImage
    /// Precomputed reference features so saving a matched look needs zero re-extraction.
    public let referenceProfile: LookMatchReferenceProfile
    /// Ordered `[.balancedEdit, .balancedLUT, .expressiveLUT]`.
    public let takes: [LookMatchTake]

    public init(
        referenceName: String,
        referenceThumbnail: CGImage,
        referenceImage: CGImage,
        referenceProfile: LookMatchReferenceProfile,
        takes: [LookMatchTake]
    ) {
        self.referenceName = referenceName
        self.referenceThumbnail = referenceThumbnail
        self.referenceImage = referenceImage
        self.referenceProfile = referenceProfile
        self.takes = takes
    }

    public func take(_ kind: LookMatchTakeKind) -> LookMatchTake? {
        takes.first { $0.kind == kind }
    }
}

/// Local AI Match a Look engine (Candidate 2B v3, 1.27 MB bundled FP16 weights,
/// ~100 ms on Apple Silicon M1 8 GB). Zero cloud calls, zero disk writes.
public enum LookMatchService {
    /// Tools that a Match a Look commit owns and replaces cleanly on the target
    /// photo while preserving framing (`geometry`, `keystone`), optics (`lens`,
    /// `noiseReduction`, `sharpening`), `whiteBalance`, `base`, and `layers`.
    public static let lookTools: Set<EditRecipe.Tool> = [
        .exposure, .highDynamicRange, .levels, .curves,
        .colorBalance, .colorEditor, .blackAndWhite,
        .clarity, .vignette, .grain, .lookMatch,
    ]

    /// Extracts the reusable `LookMatchReferenceProfile` (Vision FeaturePrint,
    /// masked visual vector, portrait skin summary, and p95 lightness) from a
    /// reference image in a single batched Vision pass.
    public static func extractReferenceProfile(
        from reference: CGImage,
        context: CIContext
    ) -> LookMatchReferenceProfile {
        let refPic = LookMatchPicture.render(from: reference, maxEdge: 384, context: context)
        let vision = LookMatchFeatures.analyzeReferenceVision(cgImage: reference, w: refPic.w, h: refPic.h)
        let refSkin = LookMatchFeatures.sampleFaceSkin(pic: refPic, faces: vision.faces)
        let sortedL = refPic.lab.map(\.x).sorted()
        let refP95L = LookMatchColor.quantile(sortedL, 0.95)
        let vis = LookMatchFeatures.visualVector(
            pic: refPic,
            cgImage: reference,
            precomputedFaces: vision.faces,
            precomputedMasks: (vision.bgWeight, vision.skinMask),
            precomputedSortedL: sortedL,
            precomputedSkin: .some(refSkin)
        )
        let skinSummary = refSkin.map {
            LookMatchReferenceProfile.SkinSummary(
                area: $0.area, l: $0.l, a: $0.a, b: $0.b, c: $0.c, hDeg: $0.hDeg
            )
        }
        return LookMatchReferenceProfile(
            modelVersion: LookMatchModel.currentModelVersion,
            featurePrint: vision.featurePrint,
            visualVector: vis,
            skinSummary: skinSummary,
            p95L: refP95L
        )
    }

    /// Computes three selectable Takes (*Subtle*, *Balanced*, *Expressive*) to
    /// match `reference` onto `target`.
    ///
    /// Anchoring rule:
    /// - If the target photo has no tone edits yet (`exposure`, `highDynamicRange`,
    ///   `levels`, `curves` all untouched), runs `AutoLight` to establish a
    ///   balanced exposure anchor first, then composes the matched look onto it.
    /// - Otherwise anchors on the user's current tone baseline and preserves all
    ///   non-look tools (`geometry`, `lens`, `whiteBalance`, `layers`, etc.).
    public static func match(
        reference: CGImage,
        referenceName: String,
        target: DevelopSource,
        baseRecipe: EditRecipe,
        context: CIContext,
        engine: DevelopEngine = DevelopEngine(),
        model: LookMatchModel? = .shared
    ) -> LookMatchProposal? {
        guard let model else { return nil }
        let profile = extractReferenceProfile(from: reference, context: context)
        let refImage512 = makeSRGBCopy(from: reference, maxEdge: 512, context: context)
        return match(
            profile: profile,
            referenceName: referenceName,
            referenceImage: refImage512,
            target: target,
            baseRecipe: baseRecipe,
            context: context,
            engine: engine,
            model: model
        )
    }

    /// Computes all three Takes from a precomputed `LookMatchReferenceProfile`
    /// (zero Vision work on the reference image — powers "Try All 3 Takes…" on
    /// saved reference presets).
    public static func match(
        profile: LookMatchReferenceProfile,
        referenceName: String,
        referenceImage: CGImage,
        target: DevelopSource,
        baseRecipe: EditRecipe,
        context: CIContext,
        engine: DevelopEngine = DevelopEngine(),
        model: LookMatchModel? = .shared
    ) -> LookMatchProposal? {
        guard let model, isCompatible(profile, with: model) else { return nil }

        let prepared = prepareTarget(
            target: target,
            baseRecipe: baseRecipe,
            context: context,
            engine: engine
        )
        let raw = model.forward(
            fp: profile.featurePrint,
            vis: profile.visualVector,
            tgt: prepared.targetSummary
        )
        let takes: [LookMatchTake] = LookMatchTakeKind.allCases.map { kind in
            let recipe = buildTake(
                kind: kind,
                raw: raw,
                profile: profile,
                referenceName: referenceName,
                prepared: prepared,
                baseRecipe: baseRecipe,
                context: context,
                engine: engine,
                model: model
            )
            return LookMatchTake(kind: kind, recipe: recipe)
        }

        let refImage512 = makeSRGBCopy(from: referenceImage, maxEdge: 512, context: context)
        let thumb = makeSRGBCopy(from: refImage512, maxEdge: 256, context: context)
        return LookMatchProposal(
            referenceName: referenceName,
            referenceThumbnail: thumb,
            referenceImage: refImage512,
            referenceProfile: profile,
            takes: takes
        )
    }

    /// Recalculates a single saved `take` fresh for `target` from a precomputed
    /// `LookMatchReferenceProfile` (runs target AutoLight if tone is untouched,
    /// target summary, MLP forward pass, and portrait skin harmonization /
    /// guardrail for ONLY the requested `take`).
    public static func matchSingleTake(
        profile: LookMatchReferenceProfile,
        referenceName: String,
        take: LookMatchTakeKind,
        target: DevelopSource,
        baseRecipe: EditRecipe,
        context: CIContext,
        engine: DevelopEngine = DevelopEngine(),
        model: LookMatchModel? = .shared
    ) -> EditRecipe? {
        guard let model, isCompatible(profile, with: model) else { return nil }

        let prepared = prepareTarget(
            target: target,
            baseRecipe: baseRecipe,
            context: context,
            engine: engine
        )
        let raw = model.forward(
            fp: profile.featurePrint,
            vis: profile.visualVector,
            tgt: prepared.targetSummary
        )
        return buildTake(
            kind: take,
            raw: raw,
            profile: profile,
            referenceName: referenceName,
            prepared: prepared,
            baseRecipe: baseRecipe,
            context: context,
            engine: engine,
            model: model
        )
    }

    // MARK: - Target preparation & lightweight 256 px evaluation proxy

    private struct TargetEvalProxy {
        let source: DevelopSource
        let scale: Double
        let bakedEV: Double
        let usesPreLookProxy: Bool

        func render(_ recipe: EditRecipe, engine: DevelopEngine) -> CIImage {
            guard usesPreLookProxy else {
                return engine.render(source, recipe: recipe, scale: scale).image
            }
            var r = recipe
            r.base = nil
            r.whiteBalance = nil
            r.noiseReduction = nil
            r.moire = nil
            r.lens = nil
            r.highDynamicRange = nil
            r.dehaze = nil
            r.adaptiveTone = nil
            r.monochrome = nil
            r.geometry = nil
            r.keystone = nil
            if bakedEV != 0 {
                var exp = r.exposure ?? .init()
                exp.exposure -= bakedEV
                r.exposure = exp == .init() ? nil : exp
            }
            return engine.render(source, recipe: r, scale: scale).image
        }
    }

    private struct PreparedTarget {
        let anchor: EditRecipe
        let evalProxy: TargetEvalProxy
        let targetSummary: [Float]
        let targetBaseSkin: LookMatchFeatures.FaceSkinSample?
    }

    private static func isCompatible(_ profile: LookMatchReferenceProfile, with model: LookMatchModel) -> Bool {
        profile.featurePrint.count == model.featurePrintDim
            && profile.visualVector.count == model.visualDim
    }

    private static func prepareTarget(
        target: DevelopSource,
        baseRecipe: EditRecipe,
        context: CIContext,
        engine: DevelopEngine
    ) -> PreparedTarget {
        // 1. Establish balanced target anchor (AutoLight if tone is untouched,
        //    else keep user's current anchor stripped of any prior match look).
        var anchor = baseRecipe.normalized
        anchor.lookMatch = nil
        anchor.colorBalance = nil
        anchor.colorEditor = nil
        anchor.blackAndWhite = nil
        anchor.luts = nil

        let toneUntouched = anchor.exposure == nil
            && anchor.highDynamicRange == nil
            && anchor.levels == nil
            && anchor.curves == nil
        if toneUntouched {
            let autoTarget = AutoLight.target(for: target, context: context)
            if let autoRes = AutoLight.solve(source: target, recipe: anchor, target: autoTarget,
                                             context: context, engine: engine) {
                anchor = autoRes.applied(to: anchor).normalized
            }
        }

        // 2. Materialize a lightweight 256 px pre-look proxy ONCE so the balanced
        //    target summary and all skin harmonization / guardrail passes run on
        //    an in-memory 256 px linear half-float still without re-decoding RAW.
        let long = Double(max(target.orientedSize.width, target.orientedSize.height, 1))
        let targetScale = min(256.0 / long, 1.0)
        let evalProxy = makeEvalProxy(
            target: target,
            targetScale: targetScale,
            anchor: anchor,
            baseRecipe: baseRecipe,
            context: context,
            engine: engine
        )

        let targetCI = evalProxy.render(anchor, engine: engine)
        let targetPic = LookMatchPicture.render(from: targetCI, maxEdge: 256, context: context)
        let sRGB = CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB()
        let tgtRect = targetCI.extent.integral
        let tgtFaces: [CGRect] = (tgtRect.width > 0 && tgtRect.height > 0)
            ? (context.createCGImage(targetCI, from: tgtRect, format: .RGBA8, colorSpace: sRGB)
                .map { LookMatchFeatures.detectFaces(cgImage: $0) } ?? [])
            : []
        let tgtSum = LookMatchFeatures.targetSummary(base: targetPic, faces: tgtFaces)
        let tgtBaseSkin = LookMatchFeatures.sampleFaceSkin(pic: targetPic, faces: tgtFaces)

        return PreparedTarget(
            anchor: anchor,
            evalProxy: evalProxy,
            targetSummary: tgtSum,
            targetBaseSkin: tgtBaseSkin
        )
    }

    private static func makeEvalProxy(
        target: DevelopSource,
        targetScale: Double,
        anchor: EditRecipe,
        baseRecipe: EditRecipe,
        context: CIContext,
        engine: DevelopEngine
    ) -> TargetEvalProxy {
        // Active layers read source geometry/masks directly and monochrome toning
        // runs downstream of pointwise; keep direct evaluation in those rare cases.
        let hasLayers = baseRecipe.layers?.contains(where: \.isEffective) == true
        let hasMonochromeToning = baseRecipe.monochrome?.toning.isIdentity == false
        guard !hasLayers, !hasMonochromeToning else {
            return TargetEvalProxy(source: target, scale: targetScale, bakedEV: 0, usesPreLookProxy: false)
        }

        var preLook = baseRecipe.normalized
        preLook.exposure = nil
        preLook.highDynamicRange = anchor.highDynamicRange
        preLook.levels = nil
        preLook.curves = nil
        preLook.colorBalance = nil
        preLook.colorEditor = nil
        preLook.blackAndWhite = nil
        preLook.clarity = nil
        preLook.vignette = nil
        preLook.grain = nil
        preLook.lookMatch = nil
        preLook.luts = nil
        preLook.sharpening = nil
        preLook.purpleFringe = nil
        preLook.protection = nil
        preLook.burnEdges = nil

        // For RAW sources, anchor EV runs inside CIRAWFilter (before its tone curve),
        // so bake it into the proxy and apply only the look's small EV delta on top.
        let bakedEV = (target.kind == .raw) ? (anchor.exposure?.exposure ?? 0) : 0
        if bakedEV != 0 {
            var exp = EditRecipe.Exposure()
            exp.exposure = bakedEV
            preLook.exposure = exp
        }

        let preLookCI = engine.render(target, recipe: preLook, scale: targetScale).image
        let extent = preLookCI.extent
        let ow = Double(extent.width)
        let oh = Double(extent.height)
        guard ow > 0, oh > 0 else {
            return TargetEvalProxy(source: target, scale: targetScale, bakedEV: 0, usesPreLookProxy: false)
        }

        let s = min(256.0 / max(ow, oh), 1.0)
        let w = max(Int((ow * s).rounded()), 1)
        let h = max(Int((oh * s).rounded()), 1)
        let bounds = CGRect(x: 0, y: 0, width: w, height: h)
        let moved = preLookCI.transformed(by: CGAffineTransform(translationX: -extent.origin.x, y: -extent.origin.y))
        let scaled: CIImage
        if w == Int(ow.rounded()) && h == Int(oh.rounded()) {
            scaled = moved.cropped(to: bounds)
        } else {
            scaled = moved.clampedToExtent()
                .transformed(by: CGAffineTransform(scaleX: Double(w) / ow, y: Double(h) / oh), highQualityDownsample: true)
                .cropped(to: bounds)
        }

        let workSpace = context.workingColorSpace
            ?? CGColorSpace(name: CGColorSpace.extendedLinearSRGB)
            ?? CGColorSpaceCreateDeviceRGB()
        guard let proxyCG = context.createCGImage(scaled, from: bounds, format: .RGBAh, colorSpace: workSpace) else {
            return TargetEvalProxy(source: target, scale: targetScale, bakedEV: 0, usesPreLookProxy: false)
        }
        let proxySource = DevelopSource(stillImage: CIImage(cgImage: proxyCG))
        return TargetEvalProxy(source: proxySource, scale: 1.0, bakedEV: bakedEV, usesPreLookProxy: true)
    }

    private static func buildTake(
        kind: LookMatchTakeKind,
        raw: [Float],
        profile: LookMatchReferenceProfile,
        referenceName: String,
        prepared: PreparedTarget,
        baseRecipe: EditRecipe,
        context: CIContext,
        engine: DevelopEngine,
        model: LookMatchModel
    ) -> EditRecipe {
        let lookDelta = model.decode(raw: raw, take: kind, referenceName: referenceName)
        var composed = compose(lookDelta, onto: prepared.anchor, preserving: baseRecipe)
        if let tgtBaseSkin = prepared.targetBaseSkin, composed.blackAndWhite?.isEnabled != true {
            if let refSkin = profile.skinSummary, refSkin.area >= 0.02 {
                composed = harmonizePortraitSkin(
                    recipe: composed,
                    kind: kind,
                    evalProxy: prepared.evalProxy,
                    tgtBaseSkin: tgtBaseSkin,
                    refSkin: refSkin,
                    refP95L: profile.p95L,
                    context: context,
                    engine: engine
                )
            } else {
                composed = guardPortraitSkinAgainstNonPortraitRef(
                    recipe: composed,
                    evalProxy: prepared.evalProxy,
                    tgtBaseSkin: tgtBaseSkin,
                    context: context,
                    engine: engine
                )
            }
        }
        return composed
    }

    private static func makeSRGBCopy(from cgImage: CGImage, maxEdge: Int, context: CIContext) -> CGImage {
        let ow = Double(max(cgImage.width, 1))
        let oh = Double(max(cgImage.height, 1))
        let scale = min(Double(maxEdge) / max(ow, oh), 1.0)
        let w = max(Int((ow * scale).rounded()), 1)
        let h = max(Int((oh * scale).rounded()), 1)
        let sRGB = CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB()
        if w == cgImage.width, h == cgImage.height, cgImage.colorSpace?.name == CGColorSpace.sRGB {
            return cgImage
        }
        let bounds = CGRect(x: 0, y: 0, width: w, height: h)
        var img = CIImage(cgImage: cgImage)
        if scale < 1.0 {
            img = img.clampedToExtent()
                .transformed(by: CGAffineTransform(scaleX: Double(w) / ow, y: Double(h) / oh), highQualityDownsample: true)
                .cropped(to: bounds)
        }
        return context.createCGImage(img, from: bounds, format: .RGBA8, colorSpace: sRGB) ?? cgImage
    }

    /// Closed-loop 2-step portrait skin-tone harmonization via native editable
    /// tools (`ColorBalance` conflict damping + `ColorEditor` `.red`/`.orange`/`.yellow`):
    /// - Measures the EXACT same forehead/cheek skin pixels (`tgtBaseSkin.indices`)
    ///   after rendering so hue drift can never evade detection.
    /// - Dampens any ColorBalance midtone/highlight cast that pushes skin AWAY from
    ///   the reference portrait's actual skin undertone (e.g. crimson lips or a
    ///   cool-cyan studio wall polluting skin into purple/pink).
    /// - Pulls skin hue & chroma cleanly toward the reference portrait's skin
    ///   while strictly preserving natural skin lightness across diverse complexions.
    private static func harmonizePortraitSkin(
        recipe: EditRecipe,
        kind: LookMatchTakeKind,
        evalProxy: TargetEvalProxy,
        tgtBaseSkin: LookMatchFeatures.FaceSkinSample,
        refSkin: LookMatchReferenceProfile.SkinSummary,
        refP95L: Float,
        context: CIContext,
        engine: DevelopEngine
    ) -> EditRecipe {
        var adjusted = recipe

        // 1. High-key studio portrait guard: a seamless white studio backdrop has
        //    low global texture (not dreamy negative clarity) and clean whites.
        if refSkin.area >= 0.08 && refP95L > 0.92 {
            if var cl = adjusted.clarity, cl.clarity < -6 {
                cl.clarity = -6
                adjusted.clarity = cl
            }
            if var lv = adjusted.levels, lv.rgb.outputWhite < 0.985 {
                lv.rgb.outputWhite = 1.0
                adjusted.levels = lv.isIdentity ? nil : lv
            }
            // High-key bright studio lighting shouldn't darken a medium-lit portrait.
            if refSkin.l > 0.72 && tgtBaseSkin.l < 0.65 {
                var exp = adjusted.exposure ?? .init()
                let lift = (kind == .expressiveLUT) ? 0.25 : 0.15
                if exp.exposure < lift {
                    exp.exposure = (lift * 20).rounded() / 20
                    adjusted.exposure = exp
                }
            }
        }

        // 2. Dampen ColorBalance wheels that either:
        //    (a) actively push skin hue OPPOSITE to the reference portrait's undertone, OR
        //    (b) inject an unmotivated olive/green cast (75°..168°) onto a portrait whose
        //        reference skin is warm/neutral (prevents sickly olive-sepia highlights/walls).
        let wantDA = Double(refSkin.a - tgtBaseSkin.a)
        let wantDB = Double(refSkin.b - tgtBaseSkin.b)
        let wantNorm = (wantDA * wantDA + wantDB * wantDB).squareRoot()
        if var cb = adjusted.colorBalance {
            func sanitizePortraitZone(_ zone: inout EditRecipe.ColorBalance.Zone, keep: Double) {
                guard zone.amount > 6 else { return }
                let h = zone.hue.truncatingRemainder(dividingBy: 360)
                let hueNorm = h < 0 ? h + 360 : h
                let isOliveGreen = (hueNorm >= 75 && hueNorm <= 168) && refSkin.hDeg < 66
                var isOpposing = false
                if wantNorm > 0.004 {
                    let rad = hueNorm * .pi / 180.0
                    let cosSim = (cos(rad) * wantDA + sin(rad) * wantDB) / wantNorm
                    isOpposing = cosSim < -0.15
                }
                if isOpposing || isOliveGreen {
                    zone.amount = (zone.amount * keep).rounded()
                    if zone.amount < 3 { zone = .init() }
                }
            }
            sanitizePortraitZone(&cb.master, keep: 0.25)
            sanitizePortraitZone(&cb.midtones, keep: 0.20)
            sanitizePortraitZone(&cb.highlights, keep: 0.25)
            sanitizePortraitZone(&cb.shadows, keep: 0.35)
            adjusted.colorBalance = cb.isIdentity ? nil : cb
        }

        // If the reference skin is warm/golden-beige (h >= 46°), don't let yellow
        // band desaturation strip all warmth out of skin tones.
        if refSkin.hDeg >= 46, var ce = adjusted.colorEditor, ce[.yellow].saturation < -18 {
            ce[.yellow].saturation = -18
            adjusted.colorEditor = ce
        }

        // 3. Two-iteration closed-loop Luminous Portrait Skin alignment on the EXACT
        //    forehead/cheek pixel indices:
        //    - Pulls skin undertone hue cleanly toward the reference portrait.
        //    - Pulls skin lightness gently toward the reference's tonal key (capped
        //      strictly at ±0.09 L, and ±0.05 L on deep complexions so deep skin is
        //      never whitewashed and fair skin is never crushed).
        //    - Blends absolute + lightness-normalised chroma (55/45) so bright pale
        //      references soften oversaturated orange skin smoothly WITHOUT crushing
        //      `.red` warmth (cheeks & lips) into monotone sepia.
        let isExp = (kind == .expressiveLUT)
        let huePull: Float = isExp ? 0.82 : 0.72
        let chromaPull: Float = isExp ? 0.68 : 0.58
        let lumaPull: Float = isExp ? 0.38 : 0.30

        var baseToRefH = refSkin.hDeg - tgtBaseSkin.hDeg
        if baseToRefH > 180 { baseToRefH -= 360 }
        if baseToRefH < -180 { baseToRefH += 360 }
        let desiredH = min(max(tgtBaseSkin.hDeg + min(max(baseToRefH * huePull, -20), 20), 28), 60)

        let dLRef = refSkin.l - tgtBaseSkin.l
        let maxLShift: Float = tgtBaseSkin.l < 0.45 ? 0.05 : 0.09
        let desiredL = min(max(tgtBaseSkin.l + min(max(dLRef * lumaPull, -maxLShift), maxLShift), 0.25), 0.88)

        let refEnv = max(4.0 * refSkin.l * (1.0 - refSkin.l), 0.30)
        let desEnv = max(4.0 * desiredL * (1.0 - desiredL), 0.30)
        let relTargetC = refSkin.c * (desEnv / refEnv)
        let goalRefC = 0.55 * refSkin.c + 0.45 * relTargetC
        let logRatio = logf(max(goalRefC, 0.015) / max(tgtBaseSkin.c, 0.015))
        let desiredC = min(max(tgtBaseSkin.c * expf(logRatio * chromaPull), tgtBaseSkin.c * 0.70), tgtBaseSkin.c * 1.30)

        for _ in 0..<2 {
            let outCI = evalProxy.render(adjusted, engine: engine)
            let outPic = LookMatchPicture.render(from: outCI, maxEdge: 256, context: context)
            guard let outSkin = LookMatchFeatures.measureSkin(pic: outPic, indices: tgtBaseSkin.indices, area: tgtBaseSkin.area) else {
                break
            }
            var dHue = desiredH - outSkin.hDeg
            if dHue > 180 { dHue -= 360 }
            if dHue < -180 { dHue += 360 }
            let stepH = min(max(Double(dHue), -24), 24)
            let stepS = min(max(Double((desiredC / max(outSkin.c, 0.015) - 1.0) * 80.0), -32), 32)
            let stepL = min(max(Double((desiredL - outSkin.l) * 180.0), -18), 18)
            guard abs(stepH) >= 1.5 || abs(stepS) >= 3.0 || abs(stepL) >= 2.5 else { break }

            let rescuingMagenta = outSkin.hDeg < 30 && stepH > 0
            // Orange carries primary skin tone; Red preserves natural rosy/lip warmth!
            let redHueW: Double = rescuingMagenta ? 0.90 : 0.40
            let redSatW: Double = stepS < 0 ? 0.25 : 0.75
            let redLumW: Double = 0.75

            var ce = adjusted.colorEditor ?? EditRecipe.ColorEditor()
            for (band, hW, sW, lW) in [
                (EditRecipe.ColorEditor.Band.orange, 1.0, 1.0, 1.0),
                (.red, redHueW, redSatW, redLumW),
            ] {
                var adj = ce[band]
                if abs(stepH) >= 1.5 {
                    adj.hue = min(max((adj.hue + stepH * hW).rounded(), -30), 30)
                }
                if abs(stepS) >= 3.0 {
                    adj.saturation = min(max((adj.saturation + stepS * sW).rounded(), -42), 55)
                }
                if abs(stepL) >= 2.5 {
                    adj.lightness = min(max((adj.lightness + stepL * lW).rounded(), -22), 25)
                }
                ce[band] = adj
            }
            adjusted.colorEditor = ce.isIdentity ? nil : ce
        }

        return adjusted.normalized
    }

    /// Universal skin-hue safety guardrail when matching a **portrait target**
    /// to a **non-portrait reference** (landscape, street, architecture):
    /// allows the reference's artistic mood & warmth/coolness through, while
    /// preventing extreme teal/magenta/green casts from pushing any complexion
    /// outside natural human skin hues (`[25°, 65°]`, max drift `±14°`).
    static func guardPortraitSkinAgainstNonPortraitRef(
        recipe: EditRecipe,
        target: DevelopSource,
        targetScale: Double,
        tgtBaseSkin: LookMatchFeatures.FaceSkinSample,
        context: CIContext,
        engine: DevelopEngine
    ) -> EditRecipe {
        let proxy = TargetEvalProxy(source: target, scale: targetScale, bakedEV: 0, usesPreLookProxy: false)
        return guardPortraitSkinAgainstNonPortraitRef(
            recipe: recipe,
            evalProxy: proxy,
            tgtBaseSkin: tgtBaseSkin,
            context: context,
            engine: engine
        )
    }

    private static func guardPortraitSkinAgainstNonPortraitRef(
        recipe: EditRecipe,
        evalProxy: TargetEvalProxy,
        tgtBaseSkin: LookMatchFeatures.FaceSkinSample,
        context: CIContext,
        engine: DevelopEngine
    ) -> EditRecipe {
        var adjusted = recipe
        let safeLo: Float = min(25, tgtBaseSkin.hDeg - 4)
        let safeHi: Float = max(65, tgtBaseSkin.hDeg + 4)

        for pass in 0..<2 {
            let outCI = evalProxy.render(adjusted, engine: engine)
            let outPic = LookMatchPicture.render(from: outCI, maxEdge: 256, context: context)
            guard let outSkin = LookMatchFeatures.measureSkin(
                pic: outPic, indices: tgtBaseSkin.indices, area: tgtBaseSkin.area
            ) else { return adjusted.normalized }

            var drift = outSkin.hDeg - tgtBaseSkin.hDeg
            if drift > 180 { drift -= 360 }
            if drift < -180 { drift += 360 }

            let clampedDrift = min(max(drift, -14), 14)
            let safeH = min(max(tgtBaseSkin.hDeg + clampedDrift, safeLo), safeHi)

            var correction = safeH - outSkin.hDeg
            if correction > 180 { correction -= 360 }
            if correction < -180 { correction += 360 }
            guard abs(correction) >= 2.5 else { break }

            // If a strong downstream magenta/purple ColorBalance cast slammed skin below 22°,
            // attenuate the offending magenta/purple wheel first so ColorEditor can recover cleanly.
            if pass == 0 && outSkin.hDeg < 22 && correction > 0, var cb = adjusted.colorBalance {
                func tamePurple(_ z: inout EditRecipe.ColorBalance.Zone, keep: Double) {
                    guard z.amount > 8 else { return }
                    var h = z.hue.truncatingRemainder(dividingBy: 360); if h < 0 { h += 360 }
                    if h >= 250 || h <= 15 {
                        z.amount = (z.amount * keep).rounded()
                        if z.amount < 3 { z = .init() }
                    }
                }
                tamePurple(&cb.master, keep: 0.30)
                tamePurple(&cb.midtones, keep: 0.25)
                tamePurple(&cb.shadows, keep: 0.40)
                adjusted.colorBalance = cb.isIdentity ? nil : cb
                continue
            }

            var ce = adjusted.colorEditor ?? EditRecipe.ColorEditor()
            let nudge = min(max(Double(correction) * 0.90, -24), 24)
            for band in [EditRecipe.ColorEditor.Band.red, .orange] {
                var adj = ce[band]
                adj.hue = min(max((adj.hue + nudge).rounded(), -30), 30)
                ce[band] = adj
            }
            adjusted.colorEditor = ce.isIdentity ? nil : ce
        }
        return adjusted.normalized
    }

    /// Composes a predicted look delta onto the balanced `anchor` while keeping
    /// every non-look tool (`geometry`, `lens`, `whiteBalance`, `layers`, etc.)
    /// from the photo's original recipe untouched.
    public static func compose(_ look: EditRecipe, onto anchor: EditRecipe,
                               preserving original: EditRecipe) -> EditRecipe {
        var out = original.normalized
        // Clear previous look-only tools before writing the new take
        out.levels = nil
        out.curves = nil
        out.colorBalance = nil
        out.colorEditor = nil
        out.blackAndWhite = nil
        out.clarity = nil
        out.vignette = nil
        out.grain = nil
        out.lookMatch = nil

        // Exposure: anchor exposure/contrast + look delta
        var exp = anchor.exposure ?? EditRecipe.Exposure()
        if let le = look.exposure {
            exp.exposure = min(max(exp.exposure + le.exposure, -5), 5)
            exp.contrast = min(max(exp.contrast + le.contrast, -100), 100)
            exp.saturation = min(max(le.saturation, -100), 100)
        }
        out.exposure = exp == EditRecipe.Exposure() ? nil : exp

        // HDR: preserve anchor's balanced highlights/shadows
        out.highDynamicRange = anchor.highDynamicRange

        // Copy predicted tone/colour/atmosphere/smooth-residual tools
        out.levels = look.levels
        out.curves = look.curves
        out.colorBalance = look.colorBalance
        out.colorEditor = look.colorEditor
        out.blackAndWhite = look.blackAndWhite
        out.clarity = look.clarity
        out.vignette = look.vignette
        out.grain = look.grain
        out.lookMatch = look.lookMatch
        return out.normalized
    }
}
