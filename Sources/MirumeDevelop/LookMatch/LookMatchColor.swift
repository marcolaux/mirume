import CoreGraphics
import CoreImage
import Foundation
import simd

/// Compact OKLab image and colour-space helpers shared by Match a Look's
/// feature extraction and 33³ display-sRGB residual cube baker.
enum LookMatchColor {
    @inline(__always)
    static func srgbDecode(_ c: Float) -> Float {
        let x = min(max(c, 0), 1)
        return x <= 0.04045 ? x / 12.92 : powf((x + 0.055) / 1.055, 2.4)
    }

    @inline(__always)
    static func srgbEncode(_ c: Float) -> Float {
        let x = min(max(c, 0), 1)
        return x <= 0.0031308 ? 12.92 * x : 1.055 * powf(x, 1 / 2.4) - 0.055
    }

    @inline(__always)
    static func srgbToOKLab(_ srgb: SIMD3<Float>) -> SIMD3<Float> {
        let r = srgbDecode(srgb.x)
        let g = srgbDecode(srgb.y)
        let b = srgbDecode(srgb.z)
        let l = cbrtf(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b)
        let m = cbrtf(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b)
        let s = cbrtf(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b)
        return SIMD3<Float>(
            0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
            1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
            0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s
        )
    }

    @inline(__always)
    static func oklabToSRGB(_ lab: SIMD3<Float>) -> SIMD3<Float> {
        let l_ = lab.x + 0.3963377774 * lab.y + 0.2158037573 * lab.z
        let m_ = lab.x - 0.1055613458 * lab.y - 0.0638541728 * lab.z
        let s_ = lab.x - 0.0894841775 * lab.y - 1.2914855480 * lab.z
        let l = l_ * l_ * l_
        let m = m_ * m_ * m_
        let s = s_ * s_ * s_
        let r = 4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s
        let g = -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s
        let b = -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s
        return SIMD3<Float>(srgbEncode(r), srgbEncode(g), srgbEncode(b))
    }

    @inline(__always)
    static func chroma(_ p: SIMD3<Float>) -> Float {
        (p.y * p.y + p.z * p.z).squareRoot()
    }

    @inline(__always)
    static func hueDeg(_ p: SIMD3<Float>) -> Float {
        let c = chroma(p)
        guard c > 1e-6 else { return 0 }
        let d = atan2f(p.z, p.y) * (180 / Float.pi)
        return d < 0 ? d + 360 : d
    }

    @inline(__always)
    static func angularDiffDeg(_ a: Float, _ b: Float) -> Float {
        var d = (a - b).truncatingRemainder(dividingBy: 360)
        if d > 180 { d -= 360 }
        if d < -180 { d += 360 }
        return abs(d)
    }

    static func quantile(_ sorted: [Float], _ q: Double) -> Float {
        guard !sorted.isEmpty else { return 0 }
        let idx = min(max(Int((q * Double(sorted.count - 1)).rounded()), 0), sorted.count - 1)
        return sorted[idx]
    }
}

struct LookMatchPicture: Sendable {
    let w: Int
    let h: Int
    let lab: [SIMD3<Float>]

    private static let sRGB = CGColorSpace(name: CGColorSpace.sRGB)!

    static func render(from image: CIImage, maxEdge: Int, context: CIContext) -> LookMatchPicture {
        let e = image.extent
        let ow = max(Double(e.width), 1)
        let oh = max(Double(e.height), 1)
        let scale = min(Double(maxEdge) / max(ow, oh), 1.0)
        let w = max(Int((ow * scale).rounded()), 1)
        let h = max(Int((oh * scale).rounded()), 1)
        let moved = image.transformed(by: CGAffineTransform(translationX: -e.origin.x, y: -e.origin.y))
        let scaled = moved.clampedToExtent()
            .transformed(by: CGAffineTransform(scaleX: Double(w) / ow, y: Double(h) / oh), highQualityDownsample: true)
            .cropped(to: CGRect(x: 0, y: 0, width: w, height: h))
        var floats = [Float](repeating: 0, count: w * h * 4)
        floats.withUnsafeMutableBytes { buf in
            context.render(scaled, toBitmap: buf.baseAddress!, rowBytes: w * 16,
                           bounds: CGRect(x: 0, y: 0, width: w, height: h), format: .RGBAf, colorSpace: sRGB)
        }
        var lab = [SIMD3<Float>](repeating: .zero, count: w * h)
        for i in 0..<(w * h) {
            lab[i] = LookMatchColor.srgbToOKLab(SIMD3<Float>(floats[4 * i], floats[4 * i + 1], floats[4 * i + 2]))
        }
        return LookMatchPicture(w: w, h: h, lab: lab)
    }

    static func render(from cgImage: CGImage, maxEdge: Int, context: CIContext) -> LookMatchPicture {
        render(from: CIImage(cgImage: cgImage), maxEdge: maxEdge, context: context)
    }

    static func thumbnail(from cgImage: CGImage, maxEdge: Int = 256, context: CIContext) -> CGImage {
        let ow = Double(cgImage.width), oh = Double(cgImage.height)
        guard max(ow, oh) > Double(maxEdge) else { return cgImage }
        let scale = Double(maxEdge) / max(ow, oh, 1)
        let w = max(Int((ow * scale).rounded()), 1)
        let h = max(Int((oh * scale).rounded()), 1)
        let img = CIImage(cgImage: cgImage)
            .clampedToExtent()
            .transformed(by: CGAffineTransform(scaleX: Double(w) / ow, y: Double(h) / oh), highQualityDownsample: true)
            .cropped(to: CGRect(x: 0, y: 0, width: w, height: h))
        return context.createCGImage(img, from: CGRect(x: 0, y: 0, width: w, height: h),
                                     format: .RGBA8, colorSpace: sRGB) ?? cgImage
    }
}
