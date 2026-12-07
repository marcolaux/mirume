import Accelerate
import CoreGraphics
import CoreImage
import Foundation
import Vision
import simd

/// Feature extractor for Candidate 2B v3 (100 % on-device, Apple Silicon M1+):
///   - Apple Vision `VNGenerateImageFeaturePrintRequest` (rev 2, 768 floats, ANE)
///   - Vision face + person + foreground masks (downweighting unshared foreground subjects)
///   - 152-dim foreground-excluded OKLab/OKLCh tone, 5-zone spatial cast, 8-band hue,
///     top-vs-bottom spatial stats, palette spread, semantic sub-types, and atmosphere vector
///   - 64-dim target colour/sky/foliage/tone summary
///   - 24-dim explicit cross-image overlap deltas (ref - target) * overlap
enum LookMatchFeatures {
    static let visualDim = 156
    static let targetDim = 68
    static let overlapDim = 28
    static let bandCentres: [Float] = [29, 62, 110, 142, 195, 264, 300, 340]

    struct FaceSkinSample: Sendable {
        let area: Float       // normalized largest-face area (0..1)
        let l: Float          // median OKLab L
        let a: Float          // median OKLab a
        let b: Float          // median OKLab b
        let c: Float          // median OKLCh chroma
        let hDeg: Float       // chroma-weighted mean OKLCh hue (degrees)
        let indices: [Int]    // pixel indices in the sampled picture (for closed-loop re-measurement)
    }

    static func detectFaces(cgImage: CGImage) -> [CGRect] {
        let req = VNDetectFaceRectanglesRequest()
        let handler = VNImageRequestHandler(cgImage: cgImage, options: [:])
        try? handler.perform([req])
        return (req.results ?? []).map(\.boundingBox)
    }

    /// Samples pure forehead + upper/mid-cheek skin pixels inside the largest
    /// detected face (explicitly excluding the lower 40 % mouth/lips/beard zone
    /// and rejecting eyes, hair, specular highlights, and monochrome images).
    static func sampleFaceSkin(pic: LookMatchPicture, faces: [CGRect]) -> FaceSkinSample? {
        guard let face = faces.max(by: { $0.width * $0.height < $1.width * $1.height }) else { return nil }
        let area = Float(face.width * face.height)
        guard area >= 0.015 else { return nil }

        // Vision boundingBox has bottom-left origin; LookMatchPicture has top-left origin.
        // Upper/mid 10%..60% vertically isolates forehead + upper/mid cheeks cleanly.
        let x0 = max(0, Int((face.minX + face.width * 0.18) * CGFloat(pic.w)))
        let x1 = min(pic.w, Int((face.maxX - face.width * 0.18) * CGFloat(pic.w)))
        let y0 = max(0, Int((1.0 - face.maxY + face.height * 0.10) * CGFloat(pic.h)))
        let y1 = min(pic.h, Int((1.0 - face.maxY + face.height * 0.60) * CGFloat(pic.h)))
        guard x1 > x0 + 2, y1 > y0 + 2 else { return nil }

        let totalCrop = (x1 - x0) * (y1 - y0)
        var indices: [Int] = []
        indices.reserveCapacity(totalCrop)
        for y in y0..<y1 {
            for x in x0..<x1 {
                let idx = y * pic.w + x
                let p = pic.lab[idx]
                let c = LookMatchColor.chroma(p)
                guard p.x >= 0.20, p.x <= 0.92, c >= 0.016, c <= 0.18 else { continue }
                let h = LookMatchColor.hueDeg(p)
                guard h >= 14, h <= 84 else { continue }
                indices.append(idx)
            }
        }
        guard indices.count >= 20, Float(indices.count) / Float(max(totalCrop, 1)) >= 0.18 else { return nil }
        return measureSkin(pic: pic, indices: indices, area: area)
    }

    /// Re-measures the exact same skin pixel indices after a look is rendered
    /// (never drops pixels even if a raw neural look pushed hue out of [14°, 84°]).
    static func measureSkin(pic: LookMatchPicture, indices: [Int], area: Float) -> FaceSkinSample? {
        guard !indices.isEmpty else { return nil }
        var ls: [Float] = [], aVals: [Float] = [], bVals: [Float] = [], cs: [Float] = []
        ls.reserveCapacity(indices.count); aVals.reserveCapacity(indices.count)
        bVals.reserveCapacity(indices.count); cs.reserveCapacity(indices.count)
        var sumSin: Float = 0, sumCos: Float = 0
        for idx in indices where idx < pic.lab.count {
            let p = pic.lab[idx]
            let c = LookMatchColor.chroma(p)
            let h = LookMatchColor.hueDeg(p)
            ls.append(p.x); aVals.append(p.y); bVals.append(p.z); cs.append(c)
            let rad = h * Float.pi / 180.0
            sumSin += sinf(rad) * max(c, 0.005)
            sumCos += cosf(rad) * max(c, 0.005)
        }
        guard ls.count >= 16 else { return nil }
        ls.sort(); aVals.sort(); bVals.sort(); cs.sort()
        var meanH = atan2f(sumSin, sumCos) * 180 / Float.pi
        if meanH < 0 { meanH += 360 }
        return FaceSkinSample(
            area: area,
            l: LookMatchColor.quantile(ls, 0.5),
            a: LookMatchColor.quantile(aVals, 0.5),
            b: LookMatchColor.quantile(bVals, 0.5),
            c: LookMatchColor.quantile(cs, 0.5),
            hDeg: meanH,
            indices: indices
        )
    }

    struct ReferenceVisionBatch: Sendable {
        let faces: [CGRect]
        let featurePrint: [Float]
        let bgWeight: [Float]
        let skinMask: [Bool]
    }

    /// Runs face detection, FeaturePrint, person segmentation, and foreground
    /// instance mask on a single `VNImageRequestHandler` so Vision reuses one
    /// decoded image buffer instead of re-preparing the image three times.
    static func analyzeReferenceVision(cgImage: CGImage, w: Int, h: Int) -> ReferenceVisionBatch {
        let handler = VNImageRequestHandler(cgImage: cgImage, options: [:])
        let faceReq = VNDetectFaceRectanglesRequest()
        let fpReq = VNGenerateImageFeaturePrintRequest()
        fpReq.revision = VNGenerateImageFeaturePrintRequestRevision2
        let personReq = VNGeneratePersonSegmentationRequest()
        personReq.qualityLevel = .balanced
        let fgReq = VNGenerateForegroundInstanceMaskRequest()

        let requests: [VNRequest] = [faceReq, fpReq, personReq, fgReq]
        do {
            try handler.perform(requests)
        } catch {
            // If an optional request (e.g. foreground mask on a flat synthetic image)
            // throws, fall back per-request on the same handler so the others still succeed.
            for req in requests {
                try? handler.perform([req])
            }
        }

        let faces = (faceReq.results ?? []).map(\.boundingBox)
        let fp = decodeFeaturePrint(from: fpReq.results?.first as? VNFeaturePrintObservation)
        let fgBuffer: CVPixelBuffer?
        if let obs = fgReq.results?.first, !obs.allInstances.isEmpty {
            fgBuffer = try? obs.generateScaledMaskForImage(forInstances: obs.allInstances, from: handler)
        } else {
            fgBuffer = nil
        }
        let masks = buildBackgroundWeights(
            faces: faces,
            personBuffer: personReq.results?.first?.pixelBuffer,
            fgBuffer: fgBuffer,
            w: w,
            h: h
        )
        return ReferenceVisionBatch(
            faces: faces,
            featurePrint: fp,
            bgWeight: masks.bgWeight,
            skinMask: masks.skinMask
        )
    }

    static func featurePrint(cgImage: CGImage) -> [Float] {
        let req = VNGenerateImageFeaturePrintRequest()
        req.revision = VNGenerateImageFeaturePrintRequestRevision2
        let handler = VNImageRequestHandler(cgImage: cgImage, options: [:])
        try? handler.perform([req])
        return decodeFeaturePrint(from: req.results?.first as? VNFeaturePrintObservation)
    }

    private static func decodeFeaturePrint(from obs: VNFeaturePrintObservation?) -> [Float] {
        guard let obs else {
            return [Float](repeating: 0, count: 768)
        }
        let n = obs.elementCount
        var out = [Float](repeating: 0, count: n)
        obs.data.withUnsafeBytes { raw in
            let ptr = raw.bindMemory(to: Float.self)
            for i in 0..<min(n, ptr.count) { out[i] = ptr[i] }
        }
        var normSq: Float = 0
        vDSP_svesq(out, 1, &normSq, vDSP_Length(out.count))
        var inv = 1.0 / max(normSq.squareRoot(), 1e-6)
        vDSP_vsmul(out, 1, &inv, &out, 1, vDSP_Length(out.count))
        return out
    }

    static func visualVector(
        pic: LookMatchPicture,
        cgImage: CGImage,
        precomputedFaces: [CGRect]? = nil,
        precomputedMasks: (bgWeight: [Float], skinMask: [Bool])? = nil,
        precomputedSortedL: [Float]? = nil,
        precomputedSkin: FaceSkinSample?? = nil
    ) -> [Float] {
        let faces = precomputedFaces ?? detectFaces(cgImage: cgImage)
        let masks = precomputedMasks ?? computeBackgroundWeights(cgImage: cgImage, w: pic.w, h: pic.h, faces: faces)
        let sL = precomputedSortedL ?? pic.lab.map(\.x).sorted()
        let prof = analyzeReference(pic: pic, masks: masks, sortedL: sL)
        let (bgWeight, skinMask) = masks
        let n = pic.lab.count
        var v: [Float] = []
        v.reserveCapacity(visualDim)

        // [0..14] 15 tone features
        let qs = [0.01, 0.05, 0.10, 0.20, 0.30, 0.50, 0.70, 0.80, 0.90, 0.95, 0.99]
        for q in qs { v.append(LookMatchColor.quantile(sL, q)) }
        let disp01 = LookMatchColor.oklabToSRGB(SIMD3<Float>(LookMatchColor.quantile(sL, 0.01), 0, 0)).x
        let disp05 = LookMatchColor.oklabToSRGB(SIMD3<Float>(LookMatchColor.quantile(sL, 0.05), 0, 0)).x
        let disp99 = LookMatchColor.oklabToSRGB(SIMD3<Float>(LookMatchColor.quantile(sL, 0.99), 0, 0)).x
        let disp95 = LookMatchColor.oklabToSRGB(SIMD3<Float>(LookMatchColor.quantile(sL, 0.95), 0, 0)).x
        v.append(disp01)
        v.append(disp05 - disp01)
        v.append(1.0 - disp99)
        v.append(disp99 - disp95)

        // [15..44] 5 tonal zones × 6 features
        let zoneEdges: [Float] = [0.0, 0.22, 0.42, 0.62, 0.82, 1.01]
        for z in 0..<5 {
            let lo = zoneEdges[z], hi = zoneEdges[z + 1]
            var sa: Float = 0, sb: Float = 0, sw: Float = 0
            var pts: [(a: Float, b: Float, c: Float)] = []
            for i in 0..<n {
                let p = pic.lab[i]
                if p.x >= lo && p.x < hi {
                    let wt = bgWeight[i]
                    sa += p.y * wt; sb += p.z * wt; sw += wt
                    if wt > 0.35 { pts.append((p.y, p.z, LookMatchColor.chroma(p))) }
                }
            }
            let ma = sw > 0 ? sa / sw : 0
            let mb = sw > 0 ? sb / sw : 0
            var coreA: Float = 0, coreB: Float = 0, stdAB: Float = 0
            if pts.count >= 16 {
                pts.sort { $0.c < $1.c }
                let k = max(8, pts.count / 3)
                for j in 0..<k { coreA += pts[j].a; coreB += pts[j].b }
                coreA /= Float(k); coreB /= Float(k)
                var varSum: Float = 0
                for pt in pts {
                    let da = pt.a - ma, db = pt.b - mb
                    varSum += da * da + db * db
                }
                stdAB = (varSum / Float(pts.count)).squareRoot()
            }
            v.append(ma * 10.0); v.append(mb * 10.0)
            v.append(coreA * 10.0); v.append(coreB * 10.0)
            v.append(stdAB * 10.0); v.append(Float(pts.count) / Float(max(n, 1)))
        }

        // [45..53] Spatial-agreement neutral casts & confidences (9 dims)
        v.append(Float(prof.shadowCast.x * 20.0)); v.append(Float(prof.shadowCast.y * 20.0)); v.append(Float(prof.shadowConf))
        v.append(Float(prof.midCast.x * 20.0)); v.append(Float(prof.midCast.y * 20.0)); v.append(Float(prof.midConf))
        v.append(Float(prof.highCast.x * 20.0)); v.append(Float(prof.highCast.y * 20.0)); v.append(Float(prof.highConf))

        // [54..65] Chroma quantiles + monochrome features (12 dims)
        let allC = pic.lab.map(LookMatchColor.chroma).sorted()
        for q in [0.10, 0.25, 0.50, 0.75, 0.90, 0.95] { v.append(LookMatchColor.quantile(allC, q) * 10.0) }
        v.append(Float(prof.bgMedianC * 10.0))
        v.append(Float(prof.bgP75C * 10.0))
        v.append(Float(prof.bgP95C * 10.0))
        v.append(prof.isMonochrome ? 1.0 : 0.0)
        v.append(Float(prof.monoShadowSat / 100.0))
        v.append(Float(prof.monoHighlightSat / 100.0))

        // [66..105] 8 OKLCh hue bands × 5 features (40 dims)
        var bCount = [Float](repeating: 0, count: 8)
        var bSin = [Float](repeating: 0, count: 8)
        var bCos = [Float](repeating: 0, count: 8)
        var bC = [Float](repeating: 0, count: 8)
        var bL = [Float](repeating: 0, count: 8)
        var bCLists: [[Float]] = Array(repeating: [], count: 8)
        for i in 0..<n {
            let p = pic.lab[i]
            let c = LookMatchColor.chroma(p)
            guard c > 0.025 else { continue }
            let wt = bgWeight[i]
            let hd = LookMatchColor.hueDeg(p)
            var bestIdx = 0, bestDist: Float = 999
            for bi in 0..<8 {
                let d = LookMatchColor.angularDiffDeg(hd, bandCentres[bi])
                if d < bestDist { bestDist = d; bestIdx = bi }
            }
            var signedDh = (hd - bandCentres[bestIdx]).truncatingRemainder(dividingBy: 360)
            if signedDh > 180 { signedDh -= 360 }
            if signedDh < -180 { signedDh += 360 }
            let rad = signedDh * Float.pi / 180.0
            bCount[bestIdx] += wt
            bSin[bestIdx] += sinf(rad) * c * wt
            bCos[bestIdx] += cosf(rad) * c * wt
            bC[bestIdx] += c * wt
            bL[bestIdx] += p.x * wt
            if wt > 0.4 { bCLists[bestIdx].append(c) }
        }
        for bi in 0..<8 {
            let cnt = bCount[bi]
            v.append(cnt / Float(max(n, 1)))
            if cnt > 4 {
                let norm = max((bSin[bi] * bSin[bi] + bCos[bi] * bCos[bi]).squareRoot(), 1e-6)
                v.append(bSin[bi] / norm)
                v.append(bCos[bi] / norm)
                v.append((bC[bi] / cnt) * 10.0)
                v.append(bL[bi] / cnt)
            } else {
                v.append(0); v.append(1); v.append(0); v.append(0.5)
            }
        }

        // [106..117] Semantic sub-types: foliage, blueSky, overcastSky, skin (12 dims)
        var folN: Float = 0, folH: Float = 0, folC: Float = 0, folL: Float = 0
        var ovN: Float = 0, ovA: Float = 0, ovB: Float = 0
        var skN: Float = 0, skA: Float = 0, skB: Float = 0
        var skyA: Float = 0, skyB: Float = 0, skyCnt: Float = 0
        for y in 0..<pic.h {
            let top = Float(y) < Float(pic.h) * 0.45
            for x in 0..<pic.w {
                let i = y * pic.w + x
                let p = pic.lab[i]
                let c = LookMatchColor.chroma(p), hd = LookMatchColor.hueDeg(p)
                if bgWeight[i] > 0.4 && p.x > 0.18 && p.x < 0.85 && c > 0.028 && hd >= 95 && hd <= 150 {
                    folN += 1; folH += (hd - 130.0) / 30.0; folC += c; folL += p.x
                }
                if top && bgWeight[i] > 0.4 && p.x > 0.42 && c > 0.035 && hd >= 195 && hd <= 275 {
                    skyA += p.y; skyB += p.z; skyCnt += 1
                }
                if top && p.x > 0.62 && c < 0.03 {
                    ovN += 1; ovA += p.y; ovB += p.z
                }
                if skinMask[i] && p.x > 0.30 && p.x < 0.88 {
                    skN += 1; skA += p.y; skB += p.z
                }
            }
        }
        v.append(folN / Float(max(n, 1)))
        v.append(folN > 10 ? folH / folN : 0)
        v.append(folN > 10 ? (folC / folN) * 10.0 : 0)
        v.append(Float(prof.blueSkyShare))
        v.append(Float((prof.blueSkyHueDeg - 242.0) / 40.0))
        v.append(Float(prof.blueSkyC * 10.0))
        v.append(ovN / Float(max(n, 1)))
        v.append(ovN > 10 ? (ovA / ovN) * 20.0 : 0)
        v.append(ovN > 10 ? (ovB / ovN) * 20.0 : 0)
        v.append(skN / Float(max(n, 1)))
        v.append(skN > 10 ? (skA / skN) * 10.0 : 0)
        v.append(skN > 10 ? (skB / skN) * 10.0 : 0)

        // [118..127] Atmosphere + mono tint + fade/whiteDim (10 dims)
        let atm = prof.atmos
        v.append(Float(atm.grain / 10.0))
        v.append(Float(prof.jpegBlockRatio))
        v.append(Float(prof.symVignette / 10.0))
        v.append(Float(atm.vignette / 10.0))
        v.append(Float(prof.clarityRatio * 10.0))
        v.append(Float(atm.clarity / 10.0))
        v.append(Float(prof.fadeEst * 10.0))
        v.append(Float(prof.whiteDimEst * 10.0))
        v.append(Float(cos(prof.monoShadowHue * .pi / 180.0) * (prof.monoShadowSat / 100.0)))
        v.append(Float(sin(prof.monoShadowHue * .pi / 180.0) * (prof.monoShadowSat / 100.0)))

        // [128..139] Top-45% vs Bottom-45% spatial tone/colour stats (12 dims)
        func halfStats(yStart: Int, yEnd: Int) -> [Float] {
            var ls: [Float] = [], cs: [Float] = []
            var sa: Float = 0, sb: Float = 0, cnt: Float = 0
            for y in yStart..<yEnd {
                for x in 0..<pic.w {
                    let p = pic.lab[y * pic.w + x]
                    ls.append(p.x); cs.append(LookMatchColor.chroma(p))
                    sa += p.y; sb += p.z; cnt += 1
                }
            }
            ls.sort(); cs.sort()
            let inv = 1.0 / max(cnt, 1)
            return [
                LookMatchColor.quantile(ls, 0.50),
                LookMatchColor.quantile(ls, 0.10),
                LookMatchColor.quantile(ls, 0.90),
                (sa * inv) * 10.0,
                (sb * inv) * 10.0,
                LookMatchColor.quantile(cs, 0.75) * 10.0,
            ]
        }
        v.append(contentsOf: halfStats(yStart: 0, yEnd: max(1, Int(Float(pic.h) * 0.45))))
        v.append(contentsOf: halfStats(yStart: min(pic.h - 1, Int(Float(pic.h) * 0.55)), yEnd: pic.h))

        // [140..147] 8-band chroma IQR (8 dims)
        for bi in 0..<8 {
            if bCLists[bi].count >= 12 {
                bCLists[bi].sort()
                v.append((LookMatchColor.quantile(bCLists[bi], 0.75) - LookMatchColor.quantile(bCLists[bi], 0.25)) * 10.0)
            } else {
                v.append(0)
            }
        }

        // [148..151] Exact blueSky (a, b, L) + foliage L (4 dims)
        v.append(skyCnt > 10 ? (skyA / skyCnt) * 10.0 : 0)
        v.append(skyCnt > 10 ? (skyB / skyCnt) * 10.0 : 0)
        v.append(Float(prof.blueSkyL))
        v.append(folN > 10 ? folL / folN : 0.5)

        // [152..155] v5: Pure forehead/cheek portrait skin stats (4 dims — feeds skinOvl!)
        let faceSkin = precomputedSkin ?? sampleFaceSkin(pic: pic, faces: faces)
        if let sk = faceSkin {
            v.append(1.0)
            v.append((sk.hDeg - 46.0) / 25.0)
            v.append(sk.c * 10.0)
            v.append(sk.l)
        } else {
            v.append(0.0); v.append(0.0); v.append(0.0); v.append(0.55)
        }

        precondition(v.count == visualDim)
        return v
    }

    static func targetSummary(base: LookMatchPicture, faces: [CGRect] = []) -> [Float] {
        let n = Float(max(base.lab.count, 1))
        let sL = base.lab.map(\.x).sorted()
        let sC = base.lab.map(LookMatchColor.chroma).sorted()
        var out: [Float] = []
        out.reserveCapacity(targetDim)

        out.append(LookMatchColor.quantile(sL, 0.05))
        out.append(LookMatchColor.quantile(sL, 0.25))
        out.append(LookMatchColor.quantile(sL, 0.50))
        out.append(LookMatchColor.quantile(sL, 0.75))
        out.append(LookMatchColor.quantile(sL, 0.95))
        out.append(LookMatchColor.quantile(sC, 0.50) * 10.0)
        out.append(LookMatchColor.quantile(sC, 0.75) * 10.0)
        out.append(LookMatchColor.quantile(sC, 0.90) * 10.0)

        var bCount = [Float](repeating: 0, count: 8)
        var bSin = [Float](repeating: 0, count: 8)
        var bCos = [Float](repeating: 0, count: 8)
        var bC = [Float](repeating: 0, count: 8)
        var bL = [Float](repeating: 0, count: 8)

        var skyN: Float = 0, skyH: Float = 0, skyC: Float = 0, skyL: Float = 0
        var ovN: Float = 0, ovA: Float = 0, ovB: Float = 0
        var folN: Float = 0, folH: Float = 0, folC: Float = 0, folL: Float = 0
        var wrmN: Float = 0, wrmH: Float = 0, wrmC: Float = 0
        var topL: Float = 0, topA: Float = 0, topCnt: Float = 0

        for y in 0..<base.h {
            let top = Float(y) < Float(base.h) * 0.45
            for x in 0..<base.w {
                let p = base.lab[y * base.w + x]
                let c = LookMatchColor.chroma(p)
                if top { topL += p.x; topA += p.y; topCnt += 1 }
                if c > 0.025 {
                    let hd = LookMatchColor.hueDeg(p)
                    var bi = 0, bd: Float = 999
                    for k in 0..<8 {
                        let d = LookMatchColor.angularDiffDeg(hd, bandCentres[k])
                        if d < bd { bd = d; bi = k }
                    }
                    var dh = (hd - bandCentres[bi]).truncatingRemainder(dividingBy: 360)
                    if dh > 180 { dh -= 360 }
                    if dh < -180 { dh += 360 }
                    let rad = dh * Float.pi / 180.0
                    bCount[bi] += 1; bSin[bi] += sinf(rad) * c; bCos[bi] += cosf(rad) * c
                    bC[bi] += c; bL[bi] += p.x

                    if top && p.x > 0.42 && c > 0.035 && hd >= 195 && hd <= 275 {
                        skyN += 1; skyH += (hd - 242.0) / 40.0; skyC += c; skyL += p.x
                    }
                    if p.x > 0.18 && p.x < 0.85 && c > 0.028 && hd >= 95 && hd <= 150 {
                        folN += 1; folH += (hd - 130.0) / 30.0; folC += c; folL += p.x
                    }
                    if p.x > 0.25 && p.x < 0.88 && c > 0.030 && hd >= 25 && hd <= 82 {
                        wrmN += 1; wrmH += (hd - 58.0) / 30.0; wrmC += c
                    }
                } else if top && p.x > 0.62 {
                    ovN += 1; ovA += p.y; ovB += p.z
                }
            }
        }
        for bi in 0..<8 {
            let cnt = bCount[bi]
            out.append(cnt / n)
            if cnt > 4 {
                let norm = max((bSin[bi] * bSin[bi] + bCos[bi] * bCos[bi]).squareRoot(), 1e-6)
                out.append(bSin[bi] / norm); out.append(bCos[bi] / norm)
                out.append((bC[bi] / cnt) * 10.0); out.append(bL[bi] / cnt)
            } else {
                out.append(0); out.append(1); out.append(0); out.append(0.5)
            }
        }

        out.append(skyN / n)
        out.append(skyN > 10 ? skyH / skyN : 0)
        out.append(skyN > 10 ? (skyC / skyN) * 10.0 : 0)
        out.append(skyN > 10 ? skyL / skyN : 0.68)
        out.append(ovN / n)
        out.append(ovN > 10 ? (ovA / ovN) * 20.0 : 0)
        out.append(ovN > 10 ? (ovB / ovN) * 20.0 : 0)
        out.append(folN / n)
        out.append(folN > 10 ? folH / folN : 0)
        out.append(folN > 10 ? (folC / folN) * 10.0 : 0)
        out.append(folN > 10 ? folL / folN : 0.5)
        out.append(wrmN / n)
        out.append(wrmN > 10 ? wrmH / wrmN : 0)
        out.append(wrmN > 10 ? (wrmC / wrmN) * 10.0 : 0)
        out.append(topCnt > 0 ? topL / topCnt : 0.5)
        out.append(topCnt > 0 ? (topA / topCnt) * 10.0 : 0)

        // [64..67] v5: Pure forehead/cheek portrait skin stats (4 dims — feeds skinOvl!)
        if let sk = sampleFaceSkin(pic: base, faces: faces) {
            out.append(1.0)
            out.append((sk.hDeg - 46.0) / 25.0)
            out.append(sk.c * 10.0)
            out.append(sk.l)
        } else {
            out.append(0.0); out.append(0.0); out.append(0.0); out.append(0.55)
        }

        precondition(out.count == targetDim)
        return out
    }

    static func overlapVector(refVis: [Float], tgtSum: [Float]) -> [Float] {
        var out: [Float] = []
        out.reserveCapacity(overlapDim)
        for bi in 0..<8 {
            let rBase = 66 + bi * 5
            let tBase = 8 + bi * 5
            let ovl = (max(refVis[rBase], 0) * max(tgtSum[tBase], 0)).squareRoot()
            let gate = min(ovl * 5.0, 1.0)
            out.append(gate * (refVis[rBase + 1] - tgtSum[tBase + 1]))
            out.append(gate * (refVis[rBase + 3] - tgtSum[tBase + 3]))
        }
        let skyOvl = min((max(refVis[109], 0) * max(tgtSum[48], 0)).squareRoot() * 8.0, 1.0)
        out.append(skyOvl)
        out.append(skyOvl * (refVis[110] - tgtSum[49]))
        out.append(skyOvl * (refVis[111] - tgtSum[50]))
        out.append(skyOvl * (refVis[150] - tgtSum[51]))
        let folOvl = min((max(refVis[106], 0) * max(tgtSum[55], 0)).squareRoot() * 6.0, 1.0)
        out.append(folOvl)
        out.append(folOvl * (refVis[107] - tgtSum[56]))
        out.append(folOvl * (refVis[108] - tgtSum[57]))
        out.append(folOvl * (refVis[151] - tgtSum[58]))
        // [24..27] v5: Explicit portrait-to-portrait skin overlap (4 dims)
        let skinOvl = refVis[152] * tgtSum[64]
        out.append(skinOvl)
        out.append(skinOvl * (refVis[153] - tgtSum[65]))
        out.append(skinOvl * (refVis[154] - tgtSum[66]))
        out.append(skinOvl * (refVis[155] - tgtSum[67]))
        precondition(out.count == overlapDim)
        return out
    }

    // MARK: - Vision foreground/person/face masks

    private static func computeBackgroundWeights(cgImage: CGImage, w: Int, h: Int,
                                                 faces: [CGRect]) -> (bgWeight: [Float], skinMask: [Bool]) {
        let handler = VNImageRequestHandler(cgImage: cgImage, options: [:])
        let personReq = VNGeneratePersonSegmentationRequest()
        personReq.qualityLevel = .balanced
        let fgReq = VNGenerateForegroundInstanceMaskRequest()
        do {
            try handler.perform([personReq, fgReq])
        } catch {
            try? handler.perform([personReq])
            try? handler.perform([fgReq])
        }
        let fgBuffer: CVPixelBuffer?
        if let obs = fgReq.results?.first, !obs.allInstances.isEmpty {
            fgBuffer = try? obs.generateScaledMaskForImage(forInstances: obs.allInstances, from: handler)
        } else {
            fgBuffer = nil
        }
        return buildBackgroundWeights(
            faces: faces,
            personBuffer: personReq.results?.first?.pixelBuffer,
            fgBuffer: fgBuffer,
            w: w,
            h: h
        )
    }

    private static func buildBackgroundWeights(
        faces: [CGRect],
        personBuffer: CVPixelBuffer?,
        fgBuffer: CVPixelBuffer?,
        w: Int,
        h: Int
    ) -> (bgWeight: [Float], skinMask: [Bool]) {
        let count = w * h
        var bgWeight = [Float](repeating: 1.0, count: count)
        var skinMask = [Bool](repeating: false, count: count)
        var maxFaceArea: Float = 0

        for f in faces {
            maxFaceArea = max(maxFaceArea, Float(f.width * f.height))
            let b = f
            let x0 = Int((b.minX + b.width * 0.2) * CGFloat(w))
            let x1 = Int((b.maxX - b.width * 0.2) * CGFloat(w))
            let y0 = Int((1.0 - b.maxY + b.height * 0.2) * CGFloat(h))
            let y1 = Int((1.0 - b.minY - b.height * 0.2) * CGFloat(h))
            for y in max(0, y0)..<min(h, y1) {
                for x in max(0, x0)..<min(w, x1) {
                    skinMask[y * w + x] = true
                }
            }
        }

        var fgMask = [Float](repeating: 0, count: count)
        if let personBuffer {
            sampleMaskBuffer(personBuffer, into: &fgMask, w: w, h: h)
        }
        if let fgBuffer {
            sampleMaskBuffer(fgBuffer, into: &fgMask, w: w, h: h)
        }

        var fgSum: Float = 0
        for v in fgMask { fgSum += v }
        let fgFraction = fgSum / Float(max(count, 1))
        if fgFraction > 0.03 && fgFraction < 0.82 {
            let skinFloor: Float = maxFaceArea >= 0.08 ? 0.50 : 0.25
            for i in 0..<count {
                let floorW: Float = skinMask[i] ? skinFloor : 0.15
                bgWeight[i] = max(floorW, 1.0 - 0.85 * fgMask[i])
            }
        }
        return (bgWeight, skinMask)
    }

    private static func sampleMaskBuffer(_ pixelBuffer: CVPixelBuffer, into out: inout [Float], w: Int, h: Int) {
        CVPixelBufferLockBaseAddress(pixelBuffer, .readOnly)
        defer { CVPixelBufferUnlockBaseAddress(pixelBuffer, .readOnly) }
        guard let base = CVPixelBufferGetBaseAddress(pixelBuffer) else { return }
        let mw = CVPixelBufferGetWidth(pixelBuffer)
        let mh = CVPixelBufferGetHeight(pixelBuffer)
        let rowBytes = CVPixelBufferGetBytesPerRow(pixelBuffer)
        let isFloat = CVPixelBufferGetPixelFormatType(pixelBuffer) == kCVPixelFormatType_OneComponent32Float
        for y in 0..<h {
            let my = min(max(Int((Float(y) + 0.5) * Float(mh) / Float(h)), 0), mh - 1)
            for x in 0..<w {
                let mx = min(max(Int((Float(x) + 0.5) * Float(mw) / Float(w)), 0), mw - 1)
                let val: Float = isFloat
                    ? base.advanced(by: my * rowBytes).assumingMemoryBound(to: Float.self)[mx]
                    : Float(base.advanced(by: my * rowBytes).assumingMemoryBound(to: UInt8.self)[mx]) / 255.0
                let idx = y * w + x
                out[idx] = max(out[idx], val)
            }
        }
    }

    // MARK: - Reference profile & atmosphere measurements

    private struct ReferenceProfile {
        let isMonochrome: Bool
        let monoShadowHue: Double
        let monoShadowSat: Double
        let monoHighlightSat: Double
        let fadeEst: Double
        let whiteDimEst: Double
        let shadowCast: SIMD2<Double>
        let shadowConf: Double
        let midCast: SIMD2<Double>
        let midConf: Double
        let highCast: SIMD2<Double>
        let highConf: Double
        let bgMedianC: Double
        let bgP75C: Double
        let bgP95C: Double
        let blueSkyShare: Double
        let blueSkyHueDeg: Double
        let blueSkyC: Double
        let blueSkyL: Double
        let jpegBlockRatio: Double
        let symVignette: Double
        let clarityRatio: Double
        let atmos: AtmosStats
    }

    private struct AtmosStats {
        let grain: Double
        let vignette: Double
        let clarity: Double
    }

    private static func analyzeReference(pic: LookMatchPicture,
                                         masks: (bgWeight: [Float], skinMask: [Bool]),
                                         sortedL: [Float]) -> ReferenceProfile {
        let w = pic.w, h = pic.h, n = pic.lab.count
        let (bgWeight, _) = masks

        var bandD95s: [Double] = []
        var shA = 0.0, shB = 0.0, shN = 0.0
        var hiA = 0.0, hiB = 0.0, hiN = 0.0
        for b in 0..<4 {
            let lo = Float(b) * 0.25, hi = Float(b + 1) * 0.25
            var aVals: [Float] = [], bVals: [Float] = []
            for p in pic.lab where p.x >= lo && p.x < hi {
                aVals.append(p.y); bVals.append(p.z)
            }
            guard aVals.count >= 32 else { continue }
            let ma = LookMatchColor.quantile(aVals.sorted(), 0.5)
            let mb = LookMatchColor.quantile(bVals.sorted(), 0.5)
            var dists: [Float] = []
            dists.reserveCapacity(aVals.count)
            for k in 0..<aVals.count {
                let da = aVals[k] - ma, db = bVals[k] - mb
                dists.append((da * da + db * db).squareRoot())
            }
            bandD95s.append(Double(LookMatchColor.quantile(dists.sorted(), 0.95)))
        }
        let isMono = !bandD95s.isEmpty && (bandD95s.reduce(0, +) / Double(bandD95s.count)) < 0.015
        var monoShHue = 230.0, monoShSat = 0.0, monoHiSat = 0.0
        if isMono {
            for p in pic.lab {
                if p.x >= 0.08 && p.x < 0.38 { shA += Double(p.y); shB += Double(p.z); shN += 1 }
                if p.x >= 0.60 && p.x <= 0.94 { hiA += Double(p.y); hiB += Double(p.z); hiN += 1 }
            }
            if shN > 20 {
                let a = shA / shN, b = shB / shN
                let c = (a * a + b * b).squareRoot()
                var deg = atan2(b, a) * 180 / .pi; if deg < 0 { deg += 360 }
                monoShHue = deg
                monoShSat = min(max((c - 0.002) / 0.00034, 0), 100)
            }
            if hiN > 20 {
                let a = hiA / hiN, b = hiB / hiN
                let c = (a * a + b * b).squareRoot()
                monoHiSat = min(max((c - 0.002) / 0.00025, 0), 100)
            }
        }

        let p01L = Double(LookMatchColor.quantile(sortedL, 0.01))
        let p05L = Double(LookMatchColor.quantile(sortedL, 0.05))
        let p10L = Double(LookMatchColor.quantile(sortedL, 0.10))
        let p50L = Double(LookMatchColor.quantile(sortedL, 0.50))
        let p90L = Double(LookMatchColor.quantile(sortedL, 0.90))
        let p95L = Double(LookMatchColor.quantile(sortedL, 0.95))
        let p99L = Double(LookMatchColor.quantile(sortedL, 0.99))

        let blackDisplay = Double(LookMatchColor.oklabToSRGB(SIMD3<Float>(Float(p01L), 0, 0)).x)
        let p05Display = Double(LookMatchColor.oklabToSRGB(SIMD3<Float>(Float(p05L), 0, 0)).x)
        let whiteDisplay = Double(LookMatchColor.oklabToSRGB(SIMD3<Float>(Float(p99L), 0, 0)).x)
        let p95Display = Double(LookMatchColor.oklabToSRGB(SIMD3<Float>(Float(p95L), 0, 0)).x)

        let lowTailTight = max(0.0, min(1.0, (0.14 - (p05Display - blackDisplay)) / 0.10))
        let notHighKeyScene = max(0.2, min(1.0, (0.72 - p50L) / 0.25))
        let fadeEst = min(max(0.0, blackDisplay - 0.025) * lowTailTight * notHighKeyScene * 0.90, 0.16)

        let highTailTight = max(0.0, min(1.0, (0.16 - (whiteDisplay - p95Display)) / 0.12))
        let notDarkScene = max(0.0, min(1.0, (p50L - 0.30) / 0.22))
        let whiteDimEst = min(max(0.0, 0.975 - whiteDisplay) * highTailTight * notDarkScene * 0.85, 0.14)

        let sh = spatialNeutralCast(pic: pic, bgWeight: bgWeight, lMin: 0.06, lMax: 0.38)
        let md = spatialNeutralCast(pic: pic, bgWeight: bgWeight, lMin: 0.38, lMax: 0.68)
        let hi = spatialNeutralCast(pic: pic, bgWeight: bgWeight, lMin: 0.68, lMax: 0.96)

        var bgChromas: [Float] = []
        bgChromas.reserveCapacity(n)
        for i in 0..<n where bgWeight[i] > 0.4 { bgChromas.append(LookMatchColor.chroma(pic.lab[i])) }
        if bgChromas.count < n / 6 { bgChromas = pic.lab.map(LookMatchColor.chroma) }
        bgChromas.sort()

        var skyCos = 0.0, skySin = 0.0, skyC = 0.0, skyL = 0.0, skyN = 0.0
        for y in 0..<h {
            let topZone = Double(y) < Double(h) * 0.45
            for x in 0..<w {
                let i = y * w + x
                let p = pic.lab[i]
                let c = Double(LookMatchColor.chroma(p))
                let hd = Double(LookMatchColor.hueDeg(p))
                if topZone && Double(bgWeight[i]) > 0.4 && p.x > 0.42 && c > 0.035 && hd >= 195 && hd <= 275 {
                    let rad = hd * .pi / 180.0
                    skyCos += cos(rad) * c; skySin += sin(rad) * c; skyC += c; skyL += Double(p.x); skyN += 1
                }
            }
        }
        var skyHue = 242.0
        if skyCos * skyCos + skySin * skySin > 1e-12 {
            skyHue = atan2(skySin, skyCos) * 180 / .pi
            if skyHue < 0 { skyHue += 360 }
        }

        let atmos = measureAtmos(pic)
        let jpegRatio = measureJPEGBlockRatio(pic)
        let symVig = measureSymmetricVignette(pic)
        let spread = max(p90L - p10L, 0.20)
        let clarityRatio = (atmos.clarity / 100.0) / spread

        return ReferenceProfile(
            isMonochrome: isMono,
            monoShadowHue: monoShHue,
            monoShadowSat: monoShSat,
            monoHighlightSat: monoHiSat,
            fadeEst: fadeEst,
            whiteDimEst: whiteDimEst,
            shadowCast: sh.cast, shadowConf: sh.conf,
            midCast: md.cast, midConf: md.conf,
            highCast: hi.cast, highConf: hi.conf,
            bgMedianC: Double(LookMatchColor.quantile(bgChromas, 0.50)),
            bgP75C: Double(LookMatchColor.quantile(bgChromas, 0.75)),
            bgP95C: Double(LookMatchColor.quantile(bgChromas, 0.95)),
            blueSkyShare: skyN / Double(max(n, 1)),
            blueSkyHueDeg: skyHue,
            blueSkyC: skyN > 0 ? skyC / skyN : 0,
            blueSkyL: skyN > 0 ? skyL / skyN : 0.68,
            jpegBlockRatio: jpegRatio,
            symVignette: symVig,
            clarityRatio: clarityRatio,
            atmos: atmos
        )
    }

    private static func spatialNeutralCast(pic: LookMatchPicture, bgWeight: [Float],
                                           lMin: Float, lMax: Float) -> (cast: SIMD2<Double>, conf: Double) {
        let w = pic.w, h = pic.h
        var cellCasts: [(a: Double, b: Double, w: Double)] = []
        for gy in 0..<3 {
            let y0 = gy * h / 3, y1 = (gy + 1) * h / 3
            for gx in 0..<3 {
                let x0 = gx * w / 3, x1 = (gx + 1) * w / 3
                var pts: [(a: Float, b: Float, c: Float, wt: Float)] = []
                for y in y0..<y1 {
                    for x in x0..<x1 {
                        let i = y * w + x
                        let p = pic.lab[i]
                        if p.x >= lMin && p.x < lMax && bgWeight[i] > 0.3 {
                            pts.append((p.y, p.z, LookMatchColor.chroma(p), bgWeight[i]))
                        }
                    }
                }
                guard pts.count >= 24 else { continue }
                pts.sort { $0.c < $1.c }
                let k = max(12, Int(Double(pts.count) * 0.45))
                var ca = Double(pts[k / 2].a), cb = Double(pts[k / 2].b)
                let bw2 = 0.025 * 0.025
                for _ in 0..<4 {
                    var sa = 0.0, sb = 0.0, sw = 0.0
                    for pt in pts {
                        let da = Double(pt.a) - ca, db = Double(pt.b) - cb
                        let d2 = da * da + db * db
                        if d2 < bw2 * 4 {
                            let kw = exp(-d2 / (2 * bw2)) * Double(pt.wt)
                            sa += Double(pt.a) * kw; sb += Double(pt.b) * kw; sw += kw
                        }
                    }
                    if sw > 1e-6 { ca = sa / sw; cb = sb / sw }
                }
                if (ca * ca + cb * cb).squareRoot() < 0.065 {
                    cellCasts.append((ca, cb, Double(pts.count)))
                }
            }
        }
        guard cellCasts.count >= 3 else { return (.zero, 0.0) }
        let sortedA = cellCasts.map(\.a).sorted()
        let sortedB = cellCasts.map(\.b).sorted()
        let medA = sortedA[sortedA.count / 2], medB = sortedB[sortedB.count / 2]
        let dists = cellCasts.map { (($0.a - medA) * ($0.a - medA) + ($0.b - medB) * ($0.b - medB)).squareRoot() }.sorted()
        let mad = dists[dists.count / 2]
        var fa = 0.0, fb = 0.0, fw = 0.0, agreeCount = 0
        for c in cellCasts {
            let d = ((c.a - medA) * (c.a - medA) + (c.b - medB) * (c.b - medB)).squareRoot()
            if d <= max(0.022, mad * 1.8) {
                fa += c.a * c.w; fb += c.b * c.w; fw += c.w; agreeCount += 1
            }
        }
        guard agreeCount >= 3, fw > 0 else { return (.zero, 0.0) }
        let sig2 = 0.014 * 0.014
        let noise2 = (mad * 1.48) * (mad * 1.48) + 0.005 * 0.005
        let conf = (sig2 / (sig2 + noise2)) * min(Double(agreeCount) / 6.0, 1.0)
        return (SIMD2<Double>(fa / fw, fb / fw), conf)
    }

    private static func measureJPEGBlockRatio(_ pic: LookMatchPicture) -> Double {
        let w = pic.w, h = pic.h
        guard w > 32, h > 32 else { return 1.0 }
        var boundarySum = 0.0, boundaryN = 0.0, innerSum = 0.0, innerN = 0.0
        for y in 2..<(h - 2) {
            for x in 2..<(w - 2) {
                let d = Double(abs(pic.lab[y * w + x].x - pic.lab[y * w + x - 1].x))
                if x % 8 == 0 { boundarySum += d; boundaryN += 1 } else { innerSum += d; innerN += 1 }
            }
        }
        guard boundaryN > 0, innerN > 0 else { return 1.0 }
        return (boundarySum / boundaryN) / max(innerSum / innerN, 1e-5)
    }

    private static func measureSymmetricVignette(_ pic: LookMatchPicture) -> Double {
        let w = pic.w, h = pic.h
        guard w > 16, h > 16 else { return 0 }
        var centreSum = 0.0, centreN = 0.0
        var cornerSums = [0.0, 0.0, 0.0, 0.0]
        var cornerNs = [0.0, 0.0, 0.0, 0.0]
        let cx = Float(w - 1) * 0.5, cy = Float(h - 1) * 0.5
        let invRx = 1.0 / max(cx, 1), invRy = 1.0 / max(cy, 1)
        for y in 0..<h {
            let dy = (Float(y) - cy) * invRy
            for x in 0..<w {
                let dx = (Float(x) - cx) * invRx
                let r = (dx * dx + dy * dy).squareRoot()
                let L = Double(pic.lab[y * w + x].x)
                if r < 0.42 { centreSum += L; centreN += 1 }
                else if r > 0.98 {
                    let q = (dy >= 0 ? 2 : 0) + (dx >= 0 ? 1 : 0)
                    cornerSums[q] += L; cornerNs[q] += 1
                }
            }
        }
        guard centreN > 0 else { return 0 }
        let centreMean = centreSum / centreN
        var diffs: [Double] = []
        for q in 0..<4 where cornerNs[q] > 0 { diffs.append((cornerSums[q] / cornerNs[q] - centreMean) * 100.0) }
        guard diffs.count == 4 else { return 0 }
        diffs.sort()
        let sym = 0.5 * (diffs[1] + diffs[2])
        let consistency = max(0.0, min(1.0, (22.0 - (diffs[3] - diffs[0])) / 14.0))
        return sym * consistency
    }

    private static func measureAtmos(_ pic: LookMatchPicture) -> AtmosStats {
        let w = pic.w, h = pic.h
        guard w > 8, h > 8 else { return AtmosStats(grain: 0, vignette: 0, clarity: 0) }
        var lum = [Float](repeating: 0, count: w * h)
        for i in 0..<(w * h) { lum[i] = pic.lab[i].x }

        var gradAndLap: [(g: Float, lap: Float)] = []
        gradAndLap.reserveCapacity((w - 2) * (h - 2) / 2)
        for y in 2..<(h - 2) {
            for x in 2..<(w - 2) {
                let i = y * w + x
                let c = lum[i]
                if c > 0.12 && c < 0.88 {
                    let g = abs(lum[i + 1] - lum[i - 1]) + abs(lum[i + w] - lum[i - w])
                    let avg4 = 0.25 * (lum[i - 1] + lum[i + 1] + lum[i - w] + lum[i + w])
                    gradAndLap.append((g, abs(c - avg4)))
                }
            }
        }
        var grainVal = 0.0
        if !gradAndLap.isEmpty {
            gradAndLap.sort { $0.g < $1.g }
            let k = max(1, Int(Double(gradAndLap.count) * 0.35))
            let laps = gradAndLap.prefix(k).map(\.lap).sorted()
            grainVal = Double(LookMatchColor.quantile(laps, 0.5)) * 1000.0
        }

        var cornerSum = 0.0, cornerN = 0.0, centreSum = 0.0, centreN = 0.0
        let cx = Float(w - 1) * 0.5, cy = Float(h - 1) * 0.5
        let invRx = 1.0 / max(cx, 1), invRy = 1.0 / max(cy, 1)
        for y in 0..<h {
            let dy = (Float(y) - cy) * invRy
            for x in 0..<w {
                let dx = (Float(x) - cx) * invRx
                let r = (dx * dx + dy * dy).squareRoot()
                let v = Double(lum[y * w + x])
                if r < 0.45 { centreSum += v; centreN += 1 } else if r > 0.95 { cornerSum += v; cornerN += 1 }
            }
        }
        let vigVal = (cornerN > 0 && centreN > 0) ? (cornerSum / cornerN - centreSum / centreN) * 100.0 : 0.0

        let rad = max(3, min(w, h) / 36)
        var tmp = [Float](repeating: 0, count: w * h)
        for y in 0..<h {
            let row = y * w
            var acc: Float = 0
            for dx in -rad...rad { acc += lum[row + min(max(dx, 0), w - 1)] }
            let inv = 1.0 / Float(2 * rad + 1)
            for x in 0..<w {
                tmp[row + x] = acc * inv
                acc += lum[row + min(x + rad + 1, w - 1)] - lum[row + max(x - rad, 0)]
            }
        }
        var blur = [Float](repeating: 0, count: w * h)
        for x in 0..<w {
            var acc: Float = 0
            for dy in -rad...rad { acc += tmp[min(max(dy, 0), h - 1) * w + x] }
            let inv = 1.0 / Float(2 * rad + 1)
            for y in 0..<h {
                blur[y * w + x] = acc * inv
                acc += tmp[min(y + rad + 1, h - 1) * w + x] - tmp[max(y - rad, 0) * w + x]
            }
        }
        var clSum = 0.0, clN = 0.0
        for i in 0..<(w * h) where lum[i] > 0.10 && lum[i] < 0.90 {
            clSum += Double(abs(lum[i] - blur[i])); clN += 1
        }
        return AtmosStats(grain: grainVal, vignette: vigVal, clarity: clN > 0 ? (clSum / clN) * 100.0 : 0.0)
    }
}
