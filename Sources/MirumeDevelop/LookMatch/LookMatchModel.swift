import Accelerate
import Foundation
import MirumeCore

/// The three interpretations offered by Match a Look: users preview all three
/// live, commit only the chosen one, and discard the others.
public enum LookMatchTakeKind: String, CaseIterable, Sendable, Identifiable, Codable, Hashable {
    /// Balanced match using editable native tools only (no smooth LUT saved).
    case balancedEdit
    /// Balanced match with editable tools + 33³ smooth display-sRGB LUT finish.
    case balancedLUT
    /// Expressive mood & palette with editable tools + 33³ smooth display-sRGB LUT finish.
    case expressiveLUT

    public var id: String { rawValue }
}

/// Bundled Candidate 2B v3 neural style predictor (`LookMatch2Bv3.bin`, 1.27 MB
/// FP16 on disk, < 0.2 ms forward pass via Accelerate on Apple Silicon M1+).
public final class LookMatchModel: Sendable {
    /// Binary format & feature-extraction schema version matching `LookMatch2Bv3.bin`.
    public static let currentModelVersion = 3

    public static let shared: LookMatchModel? = {
        guard let url = Bundle.module.url(forResource: "LookMatch2Bv3", withExtension: "bin") else { return nil }
        return LookMatchModel(url: url)
    }()

    private struct TensorMeta: Decodable {
        let name: String
        let shape: [Int]
        let dtype: String
        let offset: Int
        let count: Int
    }

    private struct Header: Decodable {
        let fp_dim: Int
        let vis_dim: Int
        let tgt_dim: Int
        let ovl_dim: Int
        let tensors: [TensorMeta]
    }

    public let featurePrintDim: Int
    public let visualDim: Int
    public let targetDim: Int
    public let overlapDim: Int
    private let tensors: [String: [Float]]

    public init?(url: URL) {
        guard let data = try? Data(contentsOf: url), data.count >= 16 else { return nil }
        let magic = String(decoding: data[0..<4], as: UTF8.self)
        guard magic == "LM2B" else { return nil }
        let version = data.subdata(in: 4..<8).withUnsafeBytes { $0.load(as: UInt32.self).littleEndian }
        let headerLen = Int(data.subdata(in: 8..<12).withUnsafeBytes { $0.load(as: UInt32.self).littleEndian })
        guard version == UInt32(Self.currentModelVersion), 12 + headerLen <= data.count else { return nil }
        let headerData = data.subdata(in: 12..<(12 + headerLen))
        guard let header = try? JSONDecoder().decode(Header.self, from: headerData),
              header.vis_dim == LookMatchFeatures.visualDim,
              header.tgt_dim == LookMatchFeatures.targetDim,
              header.ovl_dim == LookMatchFeatures.overlapDim else { return nil }
        let pad = (4 - (headerLen % 4)) % 4
        let payloadStart = 12 + headerLen + pad
        guard payloadStart <= data.count else { return nil }

        var loaded: [String: [Float]] = [:]
        data.withUnsafeBytes { raw in
            guard let base = raw.baseAddress else { return }
            for t in header.tensors {
                let start = payloadStart + t.offset
                if t.dtype == "f16" {
                    guard start + t.count * 2 <= data.count else { continue }
                    let ptr = base.advanced(by: start).assumingMemoryBound(to: Float16.self)
                    var arr = [Float](repeating: 0, count: t.count)
                    for i in 0..<t.count { arr[i] = Float(ptr[i]) }
                    loaded[t.name] = arr
                } else {
                    guard start + t.count * 4 <= data.count else { continue }
                    let ptr = base.advanced(by: start).assumingMemoryBound(to: Float.self)
                    loaded[t.name] = Array(UnsafeBufferPointer(start: ptr, count: t.count))
                }
            }
        }
        guard loaded["head.weight"] != nil, loaded["vis_mean"] != nil else { return nil }
        self.featurePrintDim = header.fp_dim
        self.visualDim = header.vis_dim
        self.targetDim = header.tgt_dim
        self.overlapDim = header.ovl_dim
        self.tensors = loaded
    }

    /// Runs the 107-output MLP forward pass (`< 0.2 ms` on M1/M2).
    func forward(fp: [Float], vis: [Float], tgt: [Float]) -> [Float] {
        let ovl = LookMatchFeatures.overlapVector(refVis: vis, tgtSum: tgt)
        let vMean = tensors["vis_mean"]!, vStd = tensors["vis_std"]!
        let tMean = tensors["tgt_mean"]!, tStd = tensors["tgt_std"]!
        var visNorm = [Float](repeating: 0, count: vis.count)
        for i in 0..<vis.count { visNorm[i] = min(max((vis[i] - vMean[i]) / vStd[i], -6.0), 6.0) }
        var tgtNorm = [Float](repeating: 0, count: tgt.count)
        for i in 0..<tgt.count { tgtNorm[i] = min(max((tgt[i] - tMean[i]) / tStd[i], -6.0), 6.0) }

        var s = silu(layerNorm(linear(fp, name: "sem1"), name: "sem_ln"))
        s = silu(linear(s, name: "sem2"))

        var v = silu(layerNorm(linear(visNorm, name: "vis1"), name: "vis_ln"))
        v = silu(linear(v, name: "vis2"))

        let gate = linear(s, name: "vis_gate").map(sigmoid)
        var gated = [Float](repeating: 0, count: v.count)
        vDSP_vmul(v, 1, gate, 1, &gated, 1, vDSP_Length(v.count))

        var tIn: [Float] = []
        tIn.reserveCapacity(tgtNorm.count + ovl.count)
        tIn.append(contentsOf: tgtNorm)
        tIn.append(contentsOf: ovl)
        let tEmb = silu(layerNorm(linear(tIn, name: "tgt1"), name: "tgt_ln"))

        var x: [Float] = []
        x.reserveCapacity(s.count + v.count + gated.count + tEmb.count)
        x.append(contentsOf: s)
        x.append(contentsOf: v)
        x.append(contentsOf: gated)
        x.append(contentsOf: tEmb)

        let h1 = silu(layerNorm(linear(x, name: "f1"), name: "f1_ln"))
        var h2 = silu(layerNorm(linear(h1, name: "f2"), name: "f2_ln"))
        vDSP_vadd(h2, 1, h1, 1, &h2, 1, vDSP_Length(h1.count))
        var h3 = silu(layerNorm(linear(h2, name: "f3"), name: "f3_ln"))
        vDSP_vadd(h3, 1, h2, 1, &h3, 1, vDSP_Length(h2.count))
        let h4 = silu(layerNorm(linear(h3, name: "f4"), name: "f4_ln"))
        return linear(h4, name: "head")
    }

    /// Decodes the 107 raw network outputs into an editable `EditRecipe` delta
    /// (with inline 60-float `EditRecipe.LookMatch` smooth finish for Balanced
    /// and Expressive takes).
    func decode(raw: [Float], take: LookMatchTakeKind, referenceName: String) -> EditRecipe {
        let scale: Double
        let moodScale: Double
        let lutScale: Double
        switch take {
        case .balancedEdit:  scale = 1.00; moodScale = 1.00; lutScale = 0.00
        case .balancedLUT:   scale = 1.00; moodScale = 1.00; lutScale = 1.00
        case .expressiveLUT: scale = 1.25; moodScale = 1.35; lutScale = 1.25
        }
        func th(_ i: Int) -> Double { Double(tanhf(raw[i])) }
        func sig(_ x: Float) -> Double { Double(1.0 / (1.0 + expf(-x))) }

        var r = EditRecipe()
        var exp = EditRecipe.Exposure()
        var lv = EditRecipe.Levels()
        var crv = EditRecipe.Curves()
        typealias Pt = EditRecipe.Curves.Point

        // 1. Tone (mood-damped exposure pull + contrast + saturation + levels + luma curve)
        let ev = min(max(0.42 * th(0) * moodScale, -0.45), 0.45)
        let con = min(max(48.0 * th(1) * scale, -55), 55)
        let sat = min(max(70.0 * th(2) * scale, -80), 45)
        if abs(ev) >= 0.03 { exp.exposure = (ev * 20).rounded() / 20 }
        if abs(con) >= 2 { exp.contrast = con.rounded() }
        if abs(sat) >= 3 { exp.saturation = sat.rounded() }

        let fade = min(0.16 * sig(raw[3] - 2.2) * scale, 0.18)
        let wDim = min(0.14 * sig(raw[4] - 2.2) * scale, 0.16)
        if fade >= 0.01 { lv.rgb.outputBlack = (fade * 200).rounded() / 200 }
        if wDim >= 0.01 { lv.rgb.outputWhite = 1.0 - (wDim * 200).rounded() / 200 }

        let q1 = min(max(0.11 * th(5) * scale, -0.12), 0.12)
        let q3 = min(max(0.11 * th(6) * scale, -0.12), 0.12)
        if abs(q1) >= 0.01 || abs(q3) >= 0.01 {
            crv.luma = [
                Pt(0, 0),
                Pt(0.25, min(max(0.25 + q1, 0.05), 0.45)),
                Pt(0.75, min(max(0.75 + q3, 0.55), 0.95)),
                Pt(1, 1),
            ]
        }

        // 2. Monochrome vs Colour
        let isBW = sig(raw[39] - 2.5) > 0.5
        if isBW {
            var bw = EditRecipe.BlackAndWhite()
            bw.isEnabled = true
            let hiA = 0.042 * th(40) * scale, hiB = 0.042 * th(41) * scale
            let shA = 0.042 * th(42) * scale, shB = 0.042 * th(43) * scale
            let hiC = (hiA * hiA + hiB * hiB).squareRoot()
            let shC = (shA * shA + shB * shB).squareRoot()
            if hiC > 0.002 {
                var d = atan2(hiB, hiA) * 180 / .pi; if d < 0 { d += 360 }
                bw.highlightHue = d.rounded()
                bw.highlightSaturation = min(hiC / 0.0005, 85).rounded()
            }
            if shC > 0.002 {
                var d = atan2(shB, shA) * 180 / .pi; if d < 0 { d += 360 }
                bw.shadowHue = d.rounded()
                bw.shadowSaturation = min(shC / 0.0005, 85).rounded()
            }
            r.blackAndWhite = bw
        } else {
            var cb = EditRecipe.ColorBalance()
            func toZone(_ ia: Int, _ ib: Int, maxPush: Double) -> EditRecipe.ColorBalance.Zone {
                let da = maxPush * th(ia) * scale
                let db = maxPush * th(ib) * scale
                let c = (da * da + db * db).squareRoot()
                let amt = min(c / 0.06 * 100.0, 68.0)
                guard amt >= 3.0 else { return .init() }
                var deg = atan2(db, da) * 180 / .pi; if deg < 0 { deg += 360 }
                return .init(hue: deg.rounded(), amount: amt.rounded())
            }
            cb.master = toZone(7, 8, maxPush: 0.045)
            cb.shadows = toZone(9, 10, maxPush: 0.050)
            cb.midtones = toZone(11, 12, maxPush: 0.042)
            cb.highlights = toZone(13, 14, maxPush: 0.050)
            if !cb.isIdentity { r.colorBalance = cb }

            var ce = EditRecipe.ColorEditor()
            let bands = EditRecipe.ColorEditor.Band.allCases
            for bi in 0..<8 {
                let dh = min(max(0.50 * th(15 + bi) * 60.0 * scale, -30), 30).rounded()
                let ds = min(max(0.68 * th(23 + bi) * 100.0 * scale, -72), 55).rounded()
                let dl = min(max(0.30 * th(31 + bi) * 100.0 * scale, -30), 30).rounded()
                if abs(dh) >= 2 || abs(ds) >= 4 || abs(dl) >= 3 {
                    ce[bands[bi]] = .init(hue: dh, saturation: ds, lightness: dl)
                }
            }
            if !ce.isIdentity { r.colorEditor = ce }
        }

        // 3. Atmosphere (Grain, Vignette, Clarity)
        let grn = min(50.0 * sig(raw[44] - 1.5) * scale, 50).rounded()
        if grn >= 8 {
            var g = EditRecipe.Grain()
            g.kind = .film
            g.amount = grn
            g.granularity = 45
            r.grain = g
        }
        let rawVig = -34.0 * sig(raw[45] - 2.0) * scale
        let vig = rawVig <= -9 ? max(rawVig + 4.0, -26).rounded() : 0
        if vig <= -5 {
            var v = EditRecipe.Vignette()
            v.amount = vig
            v.midpoint = 74
            v.feather = 78
            r.vignette = v
        }
        let clr = min(max(40.0 * th(46) * scale, -40), 40).rounded()
        if abs(clr) >= 5 {
            var cl = EditRecipe.Clarity()
            cl.clarity = clr
            r.clarity = cl
        }

        if exp != EditRecipe.Exposure() { r.exposure = exp }
        if !lv.isIdentity { r.levels = lv }
        if !crv.isIdentity { r.curves = crv }

        // 4. Compact 60-float smooth 33³ display-sRGB residual (Balanced & Expressive only)
        if lutScale > 0.01 && !isBW && raw.count >= 107 {
            var coeffs = [Float](repeating: 0, count: EditRecipe.LookMatch.coefficientCount)
            var maxAbs: Float = 0
            for k in 0..<EditRecipe.LookMatch.coefficientCount {
                let c = Float(0.08 * th(47 + k) * lutScale)
                coeffs[k] = c
                maxAbs = max(maxAbs, abs(c))
            }
            if maxAbs > 0.0015 {
                r.lookMatch = EditRecipe.LookMatch(
                    name: referenceName,
                    take: take.rawValue,
                    strength: 100,
                    isEnabled: true,
                    coefficients: coeffs
                )
            }
        }
        return r.normalized
    }

    // MARK: - Accelerate MLP ops (zero deprecated CBLAS calls)

    private func linear(_ x: [Float], name: String) -> [Float] {
        let w = tensors["\(name).weight"]!
        let b = tensors["\(name).bias"]!
        let outDim = b.count
        let inDim = x.count
        var y = [Float](repeating: 0, count: outDim)
        // Row-major [outDim × inDim] × [inDim × 1] = [outDim × 1]
        vDSP_mmul(w, 1, x, 1, &y, 1, vDSP_Length(outDim), 1, vDSP_Length(inDim))
        vDSP_vadd(y, 1, b, 1, &y, 1, vDSP_Length(outDim))
        return y
    }

    private func layerNorm(_ x: [Float], name: String) -> [Float] {
        let w = tensors["\(name).weight"]!
        let b = tensors["\(name).bias"]!
        let n = x.count
        var mean: Float = 0
        vDSP_meanv(x, 1, &mean, vDSP_Length(n))
        var centered = [Float](repeating: 0, count: n)
        var negMean = -mean
        vDSP_vsadd(x, 1, &negMean, &centered, 1, vDSP_Length(n))
        var varSum: Float = 0
        vDSP_svesq(centered, 1, &varSum, vDSP_Length(n))
        let invStd = 1.0 / ((varSum / Float(n)) + 1e-5).squareRoot()
        var out = [Float](repeating: 0, count: n)
        for i in 0..<n { out[i] = centered[i] * invStd * w[i] + b[i] }
        return out
    }

    private func silu(_ x: [Float]) -> [Float] { x.map { $0 / (1.0 + expf(-$0)) } }
    private func sigmoid(_ x: Float) -> Float { 1.0 / (1.0 + expf(-x)) }
}
