import CoreImage
import Foundation

/// The develop engine's own Core Image kernels, compiled once per process.
///
/// Kernels are Metal source compiled at runtime with
/// `CIKernel.kernels(withMetalString:)`, so the package needs no metallib build
/// step and `swift build` stays the whole build. The compile costs about half a
/// second (developbench, M2 Max), so the app touches `shared` at launch, off
/// the main actor, before anyone opens Edit.
public final class KernelLibrary: Sendable {

    /// The process-wide library, compiled on first touch.
    public static let shared: KernelLibrary = {
        do { return try KernelLibrary() } catch {
            // The source is a compile-time constant; failing here is a
            // programming error that every test would catch first.
            fatalError("Develop kernels failed to compile: \(error)")
        }
    }()

    /// WB gains × 2^EV and a log-space contrast, on scene-linear input.
    /// developbench's stand-in for a cheap pointwise stage.
    public let linearTone: CIColorKernel
    /// Highlights / shadows (local, against a smooth base) and whites / blacks
    /// (global), on scene-linear input. A RAW's highlights and shadows run it
    /// inside the decoder (`RAWLinearTone`); everything else, after.
    public let hdrTone: CIColorKernel
    /// The pointwise develop in one pass: exposure (stills), saturation,
    /// contrast, brightness, levels and curves from a 1-D LUT, then the colour
    /// editor, skin uniformity, colour balance, black & white and split toning
    /// in OKLab. Scene-linear in and out.
    public let develop: CIKernel
    /// Display-encodes and puts display luma in alpha, for the histogram.
    public let histogramEncode: CIColorKernel

    // Phase 3. Every one is a colour or warp kernel, never a second sampler
    // kernel (see the hazard in docs/DEVELOP.md); each has an alternation test.

    /// Radial lens distortion and a per-channel radial scale: a warp.
    public let lensWarp: CIWarpKernel
    /// A projective warp (keystone) from a 3×3 matrix, output pixel → source.
    public let perspectiveWarp: CIWarpKernel
    /// The picture mirrored at its border, for a wide blur's surroundings.
    public let mirrorBorder: CIWarpKernel
    /// The identity, for asking a stage for its whole extent whatever is drawn.
    public let wholeFrame: CIWarpKernel
    /// Recombines three separately warped copies into R, G and B.
    public let mergeChannels: CIColorKernel
    /// Corner brightening by r⁴, from the destination position.
    public let lightFalloff: CIColorKernel
    /// Chroma from a blurred copy, luma from the image.
    public let chromaDenoise: CIColorKernel
    /// min(r, g, b) in display encoding, for the dehaze transmission.
    public let darkChannel: CIColorKernel
    /// Transmission-based haze removal / addition.
    public let dehaze: CIColorKernel
    /// Clarity and structure in one pass.
    public let localContrast: CIColorKernel
    /// Luminance unsharp with threshold and a soft overshoot limit.
    public let sharpen: CIColorKernel
    /// Desaturates purple and magenta fringes along contrast edges.
    public let purpleFringe: CIColorKernel
    /// Sharpening and purple fringe in one pass.
    public let detail: CIColorKernel
    /// A colour or luminance range as a grey mask (layers).
    public let rangeMask: CIColorKernel
    /// A layer's result over what is below it, through its mask × opacity.
    public let layerBlend: CIColorKernel
    /// Exposure warning: red where a channel is at display white, blue where
    /// all are at black.
    public let clipWarning: CIColorKernel
    /// The zone display: chosen tonal zones hatched on the picture.
    public let zoneMark: CIColorKernel
    /// Focus peaking, step 1: the fine and the coarse band energy of display
    /// luminance, from the picture and two blurs of it.
    public let focusEnergy: CIColorKernel
    /// Focus peaking, step 2: marks where the (smoothed) fine band dominates.
    public let focusMark: CIColorKernel
    /// Frequency-separation smoothing (layers).
    public let smoothing: CIColorKernel
    /// Heal: the source's fine detail over the target's own surrounding tone.
    public let healCompose: CIColorKernel
    /// Vignette and grain, from the destination position, on the output frame.
    public let finish: CIColorKernel
    /// Display luminance in one channel, for the structure family's bases.
    public let structureLuma: CIColorKernel
    /// One direction of one level of the edge-avoiding smoothing.
    public let edgeAwarePass: CIColorKernel
    /// Structure's three bases in one picture's channels.
    public let structurePack: CIColorKernel
    /// The three steps that take the stair steps out of structure's base.
    public let structureMoments: CIColorKernel
    public let structureCoefficients: CIColorKernel
    public let structureSmooth: CIColorKernel
    /// Structure, its three tonal ranges and Fine Structure, in one pass.
    public let structureApply: CIColorKernel
    /// A print toning: the silver's colour in the darks, the paper's in the lights.
    public let toning: CIColorKernel
    /// A toe and a shoulder that bring tones beyond black and white back inside.
    public let tonalityProtection: CIColorKernel
    /// Dynamic Brightness, Amplify Whites and Blacks, Soft Contrast.
    public let adaptiveTone: CIColorKernel
    public let adaptiveSpread: CIColorKernel
    /// A control point's bell around its centre.
    public let bellMask: CIColorKernel
    /// How like the reference tone and colour each pixel is.
    public let similarityMask: CIColorKernel

    /// How long the compile took, for `developbench`.
    public let compileDuration: Duration

    public init() throws {
        let clock = ContinuousClock()
        let start = clock.now
        let kernels = try Self.compileSeparately()
        compileDuration = clock.now - start

        func kernel(_ name: String) throws -> CIKernel {
            guard let found = kernels[name] else { throw KernelError.missing(name) }
            return found
        }
        func colorKernel(_ name: String) throws -> CIColorKernel {
            guard let found = try kernel(name) as? CIColorKernel else { throw KernelError.missing(name) }
            return found
        }
        linearTone = try colorKernel("linearTone")
        hdrTone = try colorKernel("hdrTone")
        develop = try kernel("develop")
        histogramEncode = try colorKernel("histogramEncode")
        guard let warp = try kernel("lensWarp") as? CIWarpKernel else { throw KernelError.missing("lensWarp") }
        lensWarp = warp
        guard let perspective = try kernel("perspectiveWarp") as? CIWarpKernel
        else { throw KernelError.missing("perspectiveWarp") }
        perspectiveWarp = perspective
        guard let mirror = try kernel("mirrorBorder") as? CIWarpKernel else { throw KernelError.missing("mirrorBorder") }
        mirrorBorder = mirror
        guard let whole = try kernel("wholeFrame") as? CIWarpKernel else { throw KernelError.missing("wholeFrame") }
        wholeFrame = whole
        mergeChannels = try colorKernel("mergeChannels")
        lightFalloff = try colorKernel("lightFalloff")
        chromaDenoise = try colorKernel("chromaDenoise")
        darkChannel = try colorKernel("darkChannel")
        dehaze = try colorKernel("dehaze")
        localContrast = try colorKernel("localContrast")
        sharpen = try colorKernel("sharpen")
        purpleFringe = try colorKernel("purpleFringe")
        detail = try colorKernel("detail")
        rangeMask = try colorKernel("rangeMask")
        layerBlend = try colorKernel("layerBlend")
        smoothing = try colorKernel("smoothing")
        clipWarning = try colorKernel("clipWarning")
        zoneMark = try colorKernel("zoneMark")
        focusEnergy = try colorKernel("focusEnergy")
        focusMark = try colorKernel("focusMark")
        healCompose = try colorKernel("healCompose")
        finish = try colorKernel("finish")
        structureLuma = try colorKernel("structureLuma")
        edgeAwarePass = try colorKernel("edgeAwarePass")
        structurePack = try colorKernel("structurePack")
        structureMoments = try colorKernel("structureMoments")
        structureCoefficients = try colorKernel("structureCoefficients")
        structureSmooth = try colorKernel("structureSmooth")
        structureApply = try colorKernel("structureApply")
        toning = try colorKernel("toning")
        tonalityProtection = try colorKernel("tonalityProtection")
        adaptiveTone = try colorKernel("adaptiveTone")
        adaptiveSpread = try colorKernel("adaptiveSpread")
        bellMask = try colorKernel("bellMask")
        similarityMask = try colorKernel("similarityMask")
    }

    public enum KernelError: Error { case missing(String) }

    /// Compiles every kernel from a Metal string of its own: the shared
    /// helpers plus that one function.
    ///
    /// Kernels compiled together from one string were seen to return each
    /// other's previous frames when they ran on one context in turn (even
    /// plain colour kernels, whenever the input matched), while separately
    /// compiled ones did not (docs/DEVELOP.md, "Kernel cache hazard"). Each
    /// compile is independent, so they run concurrently.
    static func compileSeparately() throws -> [String: CIKernel] {
        let parts = splitKernels(source)
        final class Results: @unchecked Sendable {
            let lock = NSLock()
            var kernels: [String: CIKernel] = [:]
            var failure: (any Error)?
        }
        let results = Results()
        DispatchQueue.concurrentPerform(iterations: parts.count) { index in
            let (name, text) = parts[index]
            do {
                let compiled = try CIKernel.kernels(withMetalString: text)
                results.lock.withLock {
                    if let found = compiled.first(where: { $0.name == name }) {
                        results.kernels[name] = found
                    } else {
                        results.failure = KernelError.missing(name)
                    }
                }
            } catch {
                results.lock.withLock { results.failure = error }
            }
        }
        if let failure = results.failure { throw failure }
        return results.kernels
    }

    /// One (name, source) per `[[stitchable]]` function: the source with
    /// every other such function cut out.
    static func splitKernels(_ source: String) -> [(String, String)] {
        let chars = Array(source)
        let marker = Array("[[stitchable]]")
        var ranges: [(name: String, range: Range<Int>)] = []
        var i = 0
        while i + marker.count <= chars.count {
            guard Array(chars[i..<(i + marker.count)]) == marker else { i += 1; continue }
            var open = i
            while open < chars.count, chars[open] != "{" { open += 1 }
            // The name is the identifier just before the parameter list.
            let header = String(chars[i..<open])
            guard let paren = header.firstIndex(of: "(") else { break }
            let name = header[..<paren].split(whereSeparator: { $0 == " " || $0 == "\n" }).last.map(String.init) ?? ""
            var depth = 0
            var end = open
            while end < chars.count {
                if chars[end] == "{" { depth += 1 }
                if chars[end] == "}" { depth -= 1; if depth == 0 { end += 1; break } }
                end += 1
            }
            ranges.append((name, i..<end))
            i = end
        }
        return ranges.map { keep in
            var out = ""
            var cursor = 0
            for other in ranges where other.range != keep.range {
                out += String(chars[cursor..<other.range.lowerBound])
                cursor = other.range.upperBound
            }
            out += String(chars[cursor...])
            return (keep.name, out)
        }
    }

    static let source = #"""
    #include <CoreImage/CoreImage.h>
    using namespace metal;

    extern "C" {
    namespace coreimage {

    // Rec. 709 luminance weights; the working space is linear sRGB primaries.
    static float lum(float3 c) { return dot(c, float3(0.2126, 0.7152, 0.0722)); }

    // The sRGB transfer, extended to negative and > 1 values by symmetry and
    // continuation, so wide-gamut and HDR values survive the round trip.
    static float3 encodeDisplay(float3 c) {
        float3 a = abs(c);
        float3 lo = a * 12.92;
        float3 hi = 1.055 * pow(a, 1.0 / 2.4) - 0.055;
        return sign(c) * select(hi, lo, a <= 0.0031308);
    }
    static float3 decodeDisplay(float3 c) {
        float3 a = abs(c);
        float3 lo = a / 12.92;
        float3 hi = pow((a + 0.055) / 1.055, 2.4);
        return sign(c) * select(hi, lo, a <= 0.04045);
    }

    [[stitchable]] float4 linearTone(sample_t s, float3 gains, float contrast) {
        float3 c = max(s.rgb * gains, 0.0);
        float3 l = log2(c / 0.18 + 1e-6);
        l *= (1.0 + contrast);
        return float4(exp2(l) * 0.18, s.a);
    }

    // p = (highlights, shadows, whites, blacks), each −1…1.
    // `base` is a smooth, edge-aware luminance of the same picture; zones are
    // chosen from it, so a lifted shadow keeps its local contrast.
    // Both zones stop just short of mid-grey, and they are gentle enough that
    // a brighter base never ends up darker: at most 2 stops over 3.5 and 2.5
    // over 4, where a smoothstep's steepest slope is 1.5 / span.
    // `desaturation`: how much of a recovered highlight's colour to give up
    // per 1.4 stops of pull, towards luminance, capped at 0.55; 0 leaves the
    // colour as the multiply keeps it. A pull out of a tone shoulder escapes
    // the desaturation the shoulder gives the tones around it, and the
    // recovered area then stands out more colourful than its neighbours at
    // the same brightness (×1.5–1.8 measured on a RAW, docs/DEVELOP.md); the
    // RAW path asks for 0.4, which lands it back near the colour it had.
    // Brightening (negative highlights) is never desaturated.
    [[stitchable]] float4 hdrTone(sample_t s, sample_t base, float4 p, float desaturation) {
        float3 c = s.rgb;
        float b = max(lum(base.rgb), 1e-5);
        float lb = log2(b / 0.18);
        float shadowWeight = 1.0 - smoothstep(-4.25, -0.25, lb);
        float highlightWeight = smoothstep(0.25, 3.75, lb);
        float pull = 2.0 * max(p.x, 0.0) * highlightWeight;
        float stops = 2.5 * p.y * shadowWeight - 2.0 * p.x * highlightWeight;

        float l = max(lum(c), 1e-5);
        float ll = log2(l / 0.18);
        stops += p.z * smoothstep(-0.5, 2.5, ll);
        stops += 1.5 * p.w * (1.0 - smoothstep(-6.0, -2.0, ll));
        float3 out = c * exp2(stops);
        float amount = min(desaturation * pull / 1.4, 0.55);
        out = mix(out, float3(lum(out)), amount);
        return float4(out, s.a);
    }

    // Reads the LUT built by `ToneLUT`: x in display-encoded 0…1, RGB per
    // channel, A the luma curve. Values outside 0…1 continue with slope 1.
    static float lutValue(coreimage::sampler lut, float x, int channel) {
        float t = clamp(x, 0.0, 1.0);
        float4 v = lut.sample(lut.transform(float2(t * 1023.0 + 0.5, 0.5)));
        float y = channel == 0 ? v.r : channel == 1 ? v.g : channel == 2 ? v.b : v.a;
        return y + (x - t);
    }

    // p = (exposure EV, contrast, brightness, saturation), the last three −1…1.
    // q.x = 1 when the LUT is not the identity.
    static float3 applyTone(float3 rgb, coreimage::sampler lut, float4 p, float4 q) {
        float3 c = rgb * exp2(p.x);

        // Saturation around luminance, scene-linear.
        float l = lum(c);
        c = l + (c - l) * (1.0 + p.w);

        // Contrast: an S on display-encoded luminance that pins 0 and 1, so
        // hue and saturation are untouched and nothing clips at the ends.
        if (p.y != 0.0 && l > 1e-6) {
            float y = encodeDisplay(float3(l)).x;
            float t = clamp(y, 0.0, 1.0);
            float k = 0.5 * p.y;
            float ny = y + k * (t - 0.5) * 4.0 * t * (1.0 - t);
            c *= decodeDisplay(float3(ny)).x / l;
        }

        float3 d = encodeDisplay(c);

        // Brightness: a midtone gamma that leaves black and white in place.
        if (p.z != 0.0) {
            float g = exp2(-p.z);
            float3 a = clamp(abs(d), 0.0, 1.0);
            d = sign(d) * (pow(a, g) + (abs(d) - a));
        }

        if (q.x > 0.5) {
            d = float3(lutValue(lut, d.r, 0), lutValue(lut, d.g, 1), lutValue(lut, d.b, 2));
            float y = dot(d, float3(0.2126, 0.7152, 0.0722));
            if (y > 1e-5) {
                d *= lutValue(lut, y, 3) / y;
            }
        }
        return decodeDisplay(d);
    }

    // OKLab (Björn Ottosson), from and to linear sRGB primaries — the
    // working space. Cube roots are sign-preserving so out-of-gamut values
    // survive the round trip.
    static float3 toOKLab(float3 c) {
        float l = 0.4122214708 * c.r + 0.5363325363 * c.g + 0.0514459929 * c.b;
        float m = 0.2119034982 * c.r + 0.6806995451 * c.g + 0.1073969566 * c.b;
        float s = 0.0883024619 * c.r + 0.2817188376 * c.g + 0.6299787005 * c.b;
        l = sign(l) * pow(abs(l), 1.0 / 3.0);
        m = sign(m) * pow(abs(m), 1.0 / 3.0);
        s = sign(s) * pow(abs(s), 1.0 / 3.0);
        return float3(0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
                      1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
                      0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s);
    }
    // Hue angle in radians. A colour with no chroma has no hue: atan2(0, 0)
    // came back NaN on the GPU and the NaN survived C · (cos h, sin h),
    // which turned pure black, and 13 % of a monochrome DNG, into NaN under
    // the colour tools (2026-11-30). Such a colour gets hue 0; every caller
    // fades its effect out by chroma anyway.
    static float okHue(float3 lab) {
        return length(lab.yz) > 1e-6 ? atan2(lab.z, lab.y) : 0.0;
    }
    static float3 fromOKLab(float3 lab) {
        float l = lab.x + 0.3963377774 * lab.y + 0.2158037573 * lab.z;
        float m = lab.x - 0.1055613458 * lab.y - 0.0638541728 * lab.z;
        float s = lab.x - 0.0894841775 * lab.y - 1.2914855480 * lab.z;
        l = l * l * l; m = m * m * m; s = s * s * s;
        return float3( 4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
                      -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
                      -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s);
    }

    // Entries are stored as (v + 1) / 2; see ColorLUT.
    static float4 hueRow(coreimage::sampler lut, float hueDegrees, float row) {
        return lut.sample(lut.transform(float2(hueDegrees + 0.5, row + 0.5))) * 2.0 - 1.0;
    }

    // master/shadows/midtones/highlights: (Δa, Δb, saturation, lightness).
    // skin: (centre hue radians, uniformity hue, saturation, lightness).
    // skinTarget: (chroma, lightness, -, -). split: (hi Δa, hi Δb, sh Δa, sh Δb).
    // flags: (editor, balance, skin, black & white), each 0 or 1.
    static float3 applyColor(float3 rgb, coreimage::sampler lut,
                             float4 master, float4 shadows, float4 midtones, float4 highlights,
                             float4 skin, float4 skinTarget, float4 split, float4 flags) {
        float3 lab = toOKLab(rgb);
        float L = lab.x;
        float C = length(lab.yz);
        float h = okHue(lab);
        float hueDegrees = fmod(h * 57.29577951 + 360.0, 360.0);
        // Neutrals have no hue to speak of: colour tools fade out on them, so
        // a grey never picks up the cast of whichever band its noise lands in.
        float chromaWeight = smoothstep(0.008, 0.05, C);

        if (flags.x > 0.5 || flags.z > 0.5) {
            float4 edit = hueRow(lut, hueDegrees, 0.0);
            h += edit.x * 1.0471976 * chromaWeight;
            C *= max(1.0 + edit.y * chromaWeight, 0.0);
            L *= 1.0 + 0.35 * edit.z * chromaWeight;
            if (flags.z > 0.5) {
                float w = hueRow(lut, hueDegrees, 1.0).g * chromaWeight;
                float dh = atan2(sin(skin.x - h), cos(skin.x - h));
                h += dh * w * skin.y;
                C = mix(C, skinTarget.x, w * skin.z);
                L = mix(L, skinTarget.y, w * skin.w * 0.5);
            }
        }
        float2 ab = C * float2(cos(h), sin(h));

        if (flags.y > 0.5) {
            float l = clamp(L, 0.0, 1.0);
            float ws = (1.0 - l) * (1.0 - l);
            float wh = l * l;
            float wm = 2.0 * l * (1.0 - l);
            float4 total = master + shadows * ws + midtones * wm + highlights * wh;
            float sat = (1.0 + master.z) * (1.0 + shadows.z * ws) * (1.0 + midtones.z * wm) * (1.0 + highlights.z * wh);
            ab = ab * max(sat, 0.0) + total.xy;
            L *= exp2(0.6 * (master.w + shadows.w * ws + midtones.w * wm + highlights.w * wh));
        }

        if (flags.w > 0.5) {
            float sensitivity = hueRow(lut, hueDegrees, 1.0).r;
            L *= exp2(sensitivity * min(C / 0.12, 1.0));
            float l = clamp(L, 0.0, 1.0);
            ab = split.xy * smoothstep(0.45, 1.0, l) + split.zw * (1.0 - smoothstep(0.0, 0.55, l));
        }
        return fromOKLab(float3(L, ab));
    }

    // The whole pointwise develop in one pass: tone (exposure for stills,
    // saturation, contrast, brightness, levels, curves), then colour (editor,
    // skin, balance, black & white). One kernel rather than two, because Core
    // Image was seen to return a stale frame for the second of two sampler
    // kernels used on one context (docs/DEVELOP.md, "Kernel cache hazard"),
    // and one full-frame read and write per frame is the budget anyway.
    // toneFlags.x: tone LUT is not the identity; toneFlags.y: any tone at all.
    [[stitchable]] float4 develop(coreimage::sampler src, coreimage::sampler toneLUT, coreimage::sampler hueLUT,
                                  float4 tone, float4 toneFlags,
                                  float4 master, float4 shadows, float4 midtones, float4 highlights,
                                  float4 skin, float4 skinTarget, float4 split, float4 colorFlags,
                                  coreimage::destination dest) {
        float4 px = src.sample(src.coord());
        float3 c = px.rgb;
        if (toneFlags.y > 0.5) {
            c = applyTone(c, toneLUT, tone, toneFlags);
        }
        if (any(colorFlags > 0.5)) {
            c = applyColor(c, hueLUT, master, shadows, midtones, highlights, skin, skinTarget, split, colorFlags);
        }
        return float4(c, px.a);
    }

    [[stitchable]] float4 histogramEncode(sample_t s) {
        float3 d = clamp(encodeDisplay(s.rgb), 0.0, 1.0);
        return float4(d, dot(d, float3(0.2126, 0.7152, 0.0722)));
    }

    // MARK: Phase 3: optics

    // p = (centre x, centre y, 1 / half-diagonal, k). The source radius is
    // r·(1 − k·r²)·s with r normalised to the half-diagonal, so a positive k
    // pulls corner content inward (straightens barrel distortion) and s is the
    // channel's own radial scale (lateral chromatic aberration).
    // bounds = (min x, min y, max x, max y) of the picture: the sample point is
    // clamped into it, which is what clampedToExtent would do but without a
    // pass of its own (it measured 2–3× slower).
    [[stitchable]] float2 lensWarp(float4 p, float channelScale, float4 bounds, coreimage::destination dest) {
        float2 d = dest.coord() - p.xy;
        float r2 = dot(d, d) * p.z * p.z;
        float2 q = p.xy + d * ((1.0 - p.w * r2) * channelScale);
        return clamp(q, bounds.xy + 0.5, bounds.zw - 0.5);
    }

    // r0, r1, r2: the rows of the matrix taking an output pixel (x, y, 1) to
    // the source pixel; bounds = the picture's (min x, min y, max x, max y),
    // into which the sample point is clamped.
    [[stitchable]] float2 perspectiveWarp(float4 r0, float4 r1, float4 r2, float4 bounds,
                                          coreimage::destination dest) {
        float3 p = float3(dest.coord(), 1.0);
        float w = dot(r2.xyz, p);
        float2 q = float2(dot(r0.xyz, p), dot(r1.xyz, p)) / (abs(w) > 1e-9 ? w : 1e-9);
        return clamp(q, bounds.xy + 0.5, bounds.zw - 0.5);
    }

    // R from the first, G from the second, B from the third; p = (centre x,
    // centre y, 1 / half-diagonal, EV at the corners) folds the light falloff
    // into the same pass (0 = none).
    [[stitchable]] float4 mergeChannels(sample_t r, sample_t g, sample_t b, float4 p,
                                        coreimage::destination dest) {
        float3 c = float3(r.r, g.g, b.b);
        if (p.w != 0.0) {
            float2 d = dest.coord() - p.xy;
            float r2 = dot(d, d) * p.z * p.z;
            c *= exp2(p.w * r2 * r2);
        }
        return float4(c, g.a);
    }

    // p = (centre x, centre y, 1 / half-diagonal, EV at the corners).
    [[stitchable]] float4 lightFalloff(sample_t s, float4 p, coreimage::destination dest) {
        float2 d = dest.coord() - p.xy;
        float r2 = dot(d, d) * p.z * p.z;
        return float4(s.rgb * exp2(p.w * r2 * r2), s.a);
    }

    // MARK: Phase 3: noise

    // Keeps the image's luminance; chroma comes from the blurred copy, except
    // at strong luminance edges where the blur would bleed colour across.
    [[stitchable]] float4 chromaDenoise(sample_t s, sample_t blur, float amount) {
        float l = lum(s.rgb);
        float lb = lum(blur.rgb);
        float3 chroma = s.rgb - l;
        float3 blurred = blur.rgb - lb;
        float edge = abs(l - lb) / max(lb, 0.02);
        float w = amount * (1.0 - smoothstep(0.08, 0.4, edge));
        return float4(l + mix(chroma, blurred, w), s.a);
    }

    // MARK: Phase 3: local contrast

    [[stitchable]] float4 darkChannel(sample_t s) {
        float3 e = encodeDisplay(max(s.rgb, 0.0));
        float d = min(min(e.r, e.g), e.b);
        return float4(d, d, d, 1.0);
    }

    // amount −1…1. `dark` is the (blurred, upsampled) dark channel in display
    // encoding; `light` is the per-channel maximum of the picture, 1 × 1,
    // linear. Everything is done display-encoded, where the dark channel
    // prior holds; in scene-linear the same formula goes negative.
    [[stitchable]] float4 dehaze(sample_t s, sample_t dark, sample_t light, float amount) {
        float3 i = encodeDisplay(max(s.rgb, 0.0));
        float3 a = clamp(encodeDisplay(max(light.rgb, 0.0)), 0.35, 1.2);
        float3 j;
        if (amount >= 0.0) {
            float d = dark.r / max((a.r + a.g + a.b) / 3.0, 0.3);
            float t = clamp(1.0 - 0.85 * amount * d, 0.25, 1.0);
            j = (i - a) / t + a;
        } else {
            float t = 1.0 + 0.6 * amount;
            j = i * t + a * (1.0 - t);
        }
        return float4(decodeDisplay(max(j, 0.0)), s.a);
    }

    // p = (clarity, structure, method, fade): −1…1 each; method 0 natural,
    // 1 punch, 2 neutral. `large` is the edge-aware blur at clarity's radius,
    // `small` the plain blur at structure's. Log luminance with a midtone
    // weight, so shadows and highlights are left alone.
    [[stitchable]] float4 localContrast(sample_t s, sample_t large, sample_t small, float4 p) {
        float3 c = s.rgb;
        float l = max(lum(c), 1e-5);
        float ll = log2(l);
        float dLarge = ll - log2(max(lum(large.rgb), 1e-5));
        float dSmall = ll - log2(max(lum(small.rgb), 1e-5));
        float mid = log2(l / 0.18);
        float w = exp(-(mid * mid) / 12.5);
        float stops = (p.x * dLarge + p.y * p.w * dSmall) * 0.9 * w;
        if (p.z > 1.5) {
            float edge = max(abs(dLarge), abs(dSmall));
            stops /= 1.0 + (edge * edge) / 2.25;
        }
        if (p.z > 0.5 && p.z < 1.5) { stops *= 1.3; }
        stops = clamp(stops, -2.0, 2.0);
        float f = exp2(stops);
        float3 o = c * f;
        if (p.z > 0.5 && p.z < 1.5) {
            float lo = l * f;
            o = lo + (o - lo) * (1.0 + 0.5 * clamp(stops, -1.0, 1.0));
        }
        return float4(o, s.a);
    }

    // MARK: Phase 3: detail

    // p = (gain, threshold in display levels 0…1, soft limit (0 = none), -).
    static float3 sharpenRGB(float3 c, float3 blur, float4 p) {
        float l = lum(c);
        if (l < 1e-5) { return c; }
        float y = encodeDisplay(float3(l)).x;
        float yb = encodeDisplay(float3(max(lum(blur), 0.0))).x;
        float d = y - yb;
        float gate = p.y > 0.0 ? smoothstep(p.y * 0.5, p.y * 1.5, abs(d)) : 1.0;
        float delta = p.x * d * gate;
        if (p.z > 0.0) { delta = p.z * tanh(delta / p.z); }
        float nl = decodeDisplay(float3(y + delta)).x;
        return c * clamp(nl / l, 0.0, 8.0);
    }

    static float3 defringeRGB(float3 c, float3 blur, float amount) {
        float3 lab = toOKLab(c);
        float lb = toOKLab(blur).x;
        float h = fmod(okHue(lab) * 57.29577951 + 360.0, 360.0);
        float hue = smoothstep(265.0, 280.0, h) * (1.0 - smoothstep(345.0, 360.0, h));
        float edge = smoothstep(0.015, 0.09, abs(lab.x - lb));
        float k = clamp(amount * hue * edge, 0.0, 1.0);
        lab.yz *= 1.0 - k;
        return fromOKLab(lab);
    }

    [[stitchable]] float4 sharpen(sample_t s, sample_t blur, float4 p) {
        return float4(sharpenRGB(s.rgb, blur.rgb, p), s.a);
    }

    [[stitchable]] float4 purpleFringe(sample_t s, sample_t blur, float amount) {
        return float4(defringeRGB(s.rgb, blur.rgb, amount), s.a);
    }

    // Both in one pass, sharpening first. The fringe's edge measure is taken
    // against the blur of the unsharpened picture, which is the same edge.
    [[stitchable]] float4 detail(sample_t s, sample_t sharpBlur, sample_t fringeBlur, float4 p, float amount) {
        float3 c = sharpenRGB(s.rgb, sharpBlur.rgb, p);
        return float4(defringeRGB(c, fringeBlur.rgb, amount), s.a);
    }

    // MARK: Exposure warning

    // p = (highlight threshold, shadow threshold), display-encoded 0…1.
    // Highlights: any channel at or above the threshold (a clipped channel
    // shifts hue even when the others are not). Shadows: every channel at or
    // below it. Everything else passes. Display values: the encode is the
    // sRGB one the rest of the engine uses, so >1 (EDR) counts as clipped.
    [[stitchable]] float4 clipWarning(sample_t s, float2 p) {
        float3 d = encodeDisplay(s.rgb);
        float high = max(max(d.r, d.g), d.b);
        float low = min(min(d.r, d.g), d.b);
        if (high >= p.x) { return float4(1.0, 0.0, 0.0, s.a); }
        if (high <= p.y && low <= p.y) { return float4(0.0, 0.0, 1.0, s.a); }
        return s;
    }

    // The zone display: eleven equal bands of display luminance, 0 (black)
    // to X (white). Pixels of a chosen zone are hatched: diagonal stripes of
    // the zone's own colour, the picture showing between them. `zones` is
    // the chosen set as a sum of 2^zone; stripe = the stripes' period in
    // pixels of the view.
    [[stitchable]] float4 zoneMark(sample_t s, float zones, float stripe, coreimage::destination dest) {
        float y = clamp(encodeDisplay(float3(max(lum(s.rgb), 0.0))).x, 0.0, 1.0);
        float zone = min(floor(y * 11.0), 10.0);
        // Half added: exp2 is not exact on every GPU, and a quotient a hair
        // under a whole number would read the neighbouring bit.
        if (fmod(floor((zones + 0.5) / exp2(zone)), 2.0) < 0.5) { return s; }
        float2 p = dest.coord();
        if (fract((p.x + p.y) / stripe) >= 0.5) { return s; }
        // Hues a third of the wheel apart for neighbouring zones, so two
        // chosen side by side are told apart; dark zones get a light mark
        // and light zones a dark one.
        float h = fract(zone * 0.381966);
        float3 hue = clamp(abs(fract(h + float3(0.0, 2.0 / 3.0, 1.0 / 3.0)) * 6.0 - 3.0) - 1.0, 0.0, 1.0);
        float3 mark = mix(hue, float3(y < 0.5 ? 1.0 : 0.0), 0.25);
        return float4(decodeDisplay(mark), s.a);
    }

    // MARK: Focus peaking

    static float displayLuma(float3 c) {
        return encodeDisplay(float3(max(lum(c), 0.0))).x;
    }

    // The picture and two blurs of it (σ and 3σ): R the fine band |Y − Y₁|,
    // G the coarse band |Y₁ − Y₂|, in display luminance, so a dark and a
    // bright edge of the same perceived contrast weigh the same. A sharp
    // edge puts its energy in the fine band; a defocused one in the coarse.
    [[stitchable]] float4 focusEnergy(sample_t s, sample_t b1, sample_t b2) {
        float y = displayLuma(s.rgb);
        float y1 = displayLuma(b1.rgb);
        float y2 = displayLuma(b2.rgb);
        return float4(abs(y - y1), abs(y1 - y2), 0.0, 1.0);
    }

    // p = (fine band floor, fine-to-coarse ratio threshold, -, -); colour =
    // overlay (rgb, alpha = how strongly). `energy` has been smoothed, so the
    // marks are runs of pixels, not specks. On a sharp edge the fine band is
    // about as strong as the coarse (ratio ~1); on a defocused one it is a
    // third of it or less.
    [[stitchable]] float4 focusMark(sample_t s, sample_t energy, float4 p, float4 color) {
        float fine = energy.r;
        float ratio = fine / (energy.g + 1e-3);
        float level = smoothstep(p.x, p.x * 1.5, fine);
        float focus = smoothstep(p.y, p.y * 1.4, ratio);
        float m = level * focus * color.a;
        return float4(mix(s.rgb, color.rgb, m), s.a);
    }

    // MARK: Phase 5: layers

    // p = (kind: 0 hue, 1 luminance; then
    //   hue:        a = centre in OKLCh degrees, b = width, c = smoothness 0…100;
    //   luminance:  a = low, b = high, c = softness; all display 0…1).
    // The hue weight is the colour editor's: one in the core, a raised cosine
    // outside it, faded out on neutrals, which have no hue to select.
    [[stitchable]] float4 rangeMask(sample_t s, float4 p) {
        float m;
        if (p.x < 0.5) {
            float3 lab = toOKLab(s.rgb);
            float chroma = length(lab.yz);
            float h = fmod(okHue(lab) * 57.29577951 + 360.0, 360.0);
            float d = abs(fmod(h - p.y + 540.0, 360.0) - 180.0);
            float core = max(p.z, 1.0) * 0.5;
            float feather = max(p.z * p.w / 100.0, 0.5);
            float w = d <= core ? 1.0
                : (d < core + feather ? 0.5 * (1.0 + cos(3.14159265 * (d - core) / feather)) : 0.0);
            m = w * smoothstep(0.01, 0.05, chroma);
        } else {
            float y = encodeDisplay(float3(max(lum(s.rgb), 0.0))).x;
            float soft = max(p.w, 1e-3);
            m = smoothstep(p.y - soft, p.y, y) * (1.0 - smoothstep(p.z, p.z + soft, y));
        }
        return float4(m, m, m, 1.0);
    }

    // A control point's falloff, as measured on Silver Efex: a bell that is
    // 0.65 at the radius, half at 1.1 × and 0.10 at 2.2 × the radius,
    // 1 / (1 + (u / a)^p) with a = 1.068, p = 2.95 (within 0.02 of all ten
    // measured rings). u is the distance from the centre in radii, on the
    // ellipse's own axes.
    // centre = (x, y, cos, sin) of the turn; shape = (1/rx, 1/ry, a, p).
    // `s` is only there to give the kernel an extent.
    [[stitchable]] float4 bellMask(sample_t s, float4 centre, float4 shape, coreimage::destination dest) {
        float2 d = dest.coord() - centre.xy;
        float2 q = float2(d.x * centre.z + d.y * centre.w, -d.x * centre.w + d.y * centre.z) * shape.xy;
        float u = length(q);
        float m = 1.0 / (1.0 + pow(max(u / shape.z, 1e-6), shape.w));
        return float4(m, m, m, 1.0);
    }

    // How like the reference a pixel is: its tone (the plain mean of the
    // display-encoded channels, which is what Silver Efex compares) and its
    // colour (the channels' differences from that mean, so brightness does
    // not count). `reference` is a 1 × 1 picture, the average under the
    // control point.
    // p = (tone half-distance, tone exponent, colour half-distance, 0);
    // blend = (how much of the tone term counts, how much of the colour term).
    [[stitchable]] float4 similarityMask(sample_t s, sample_t reference, float4 p, float2 blend) {
        float3 c = encodeDisplay(max(s.rgb, float3(0.0)));
        float3 r = encodeDisplay(max(reference.rgb, float3(0.0)));
        float mc = (c.r + c.g + c.b) / 3.0, mr = (r.r + r.g + r.b) / 3.0;
        float tone = 1.0 / (1.0 + pow(abs(mc - mr) / p.x, p.y));
        float dc = length((c - mc) - (r - mr)) / p.z;
        float colour = 1.0 / (1.0 + dc * dc);
        float m = mix(1.0, tone, blend.x) * mix(1.0, colour, blend.y);
        return float4(m, m, m, 1.0);
    }

    [[stitchable]] float4 layerBlend(sample_t layer, sample_t base, sample_t mask, float opacity) {
        float m = clamp(mask.r * opacity, 0.0, 1.0);
        return float4(mix(base.rgb, layer.rgb, m), base.a);
    }

    // p = (amount 0…1, texture 0…1). Three bands, display-encoded: the fine
    // one (pores), the middle one (blotches, uneven tone) and the base. The
    // middle band goes with `amount`; the fine one keeps `texture` of itself
    // at full amount.
    [[stitchable]] float4 smoothing(sample_t s, sample_t fineBlur, sample_t coarseBlur, float2 p) {
        float3 c = encodeDisplay(s.rgb);
        float3 f = encodeDisplay(fineBlur.rgb);
        float3 k = encodeDisplay(coarseBlur.rgb);
        float3 o = k + (f - k) * (1.0 - p.x) + (c - f) * (1.0 - p.x * (1.0 - p.y));
        return float4(decodeDisplay(o), s.a);
    }

    // Heal. `shifted` is the picture moved so the source sits on the target,
    // `shiftedLow` its blur; `numerator` / `denominator` are the blurs of the
    // picture × (1 − mask) and of (1 − mask): their ratio is the target's
    // surroundings blurred over the masked area (normalised convolution). The
    // result is that tone and colour with the source's fine detail on it. Where
    // the area is too big for its border to reach (denominator ~ 0) the
    // source's own low frequencies are kept, which is a clone.
    [[stitchable]] float4 healCompose(sample_t shifted, sample_t shiftedLow, sample_t numerator,
                                      sample_t denominator) {
        float w = smoothstep(0.02, 0.2, denominator.r);
        float3 targetLow = mix(shiftedLow.rgb, numerator.rgb / max(denominator.r, 1e-4), w);
        return float4(targetLow + (shifted.rgb - shiftedLow.rgb), shifted.a);
    }

    // MARK: Phase 3: finish

    static float hash21(float2 p) {
        float3 q = fract(float3(p.x, p.y, p.x) * float3(0.1031, 0.1030, 0.0973));
        q += dot(q, q.yzx + 33.33);
        return fract((q.x + q.y) * q.z);
    }

    // Value noise in −1…1 at cell size 1, smooth between lattice points.
    static float valueNoise(float2 p) {
        float2 i = floor(p);
        float2 f = fract(p);
        float2 u = f * f * (3.0 - 2.0 * f);
        float a = hash21(i), b = hash21(i + float2(1, 0));
        float c = hash21(i + float2(0, 1)), d = hash21(i + float2(1, 1));
        return mix(mix(a, b, u.x), mix(c, d, u.x), u.y) * 2.0 - 1.0;
    }

    // frame = (width, height, render scale, grain shift x).
    // vignette = (EV at the corners, midpoint 0…1, roundness 0…1 (0 follows
    //   the frame, 1 a circle), feather 0…1).
    // grain = (amount 0…1, cell size in source pixels, kind 0 fine / 1 soft /
    //   2 harsh, grain shift y). The shift moves the noise lattice by a
    //   per-frame offset (0 for a still), so grain on video does not sit.
    // film = (hardness −1…1, the middle octave's cell in output pixels):
    //   the film kind (grain.z = 3) only.
    // centre = the vignette's centre, as an offset from the middle in shares
    //   of half the frame (y up, as the coordinates here are).
    // burn = the four borders' strengths 0…1 (left, right, top, bottom);
    //   burnLow and burnHigh = where each one's ramp starts and ends, as a
    //   distance from its border in shares of the frame's width or height.
    [[stitchable]] float4 finish(sample_t s, float4 frame, float4 vignette, float4 grain, float2 film,
                                 float2 centre, float4 burn, float4 burnLow, float4 burnHigh,
                                 coreimage::destination dest) {
        if (s.a <= 0.0001) { return float4(0.0); }
        float3 c = s.rgb;
        float2 pos = dest.coord();
        if (vignette.x != 0.0) {
            float2 middle = frame.xy * 0.5;
            float halfDiagonal = length(middle);
            float2 radii = mix(middle * 1.41421356, float2(halfDiagonal), vignette.z);
            float r = length((pos - middle * (1.0 + centre)) / max(radii, 1.0));
            float width = 0.15 + 0.85 * vignette.w;
            float t = clamp(0.5 + (r - vignette.y) / width, 0.0, 1.0);
            float v = t * t * (3.0 - 2.0 * t);
            c *= exp2(vignette.x * v);
        }
        if (burn.x + burn.y + burn.z + burn.w > 0.0) {
            // Each border darkens by itself and they multiply, on the
            // display scale: half-way down the ramp is a tone of 40% to 50%,
            // not half the light (measured on Silver Efex: black over the
            // outer 15% of the width, 40% a quarter of the way in, at
            // strength 100, size 50, transition 50).
            float2 u = pos / max(frame.xy, float2(1.0));
            float4 d = float4(u.x, 1.0 - u.x, 1.0 - u.y, u.y);
            float4 open = smoothstep(burnLow, max(burnHigh, burnLow + 1e-4), d);
            float4 g = 1.0 - burn * (1.0 - open);
            float all = g.x * g.y * g.z * g.w;
            // Only where a border reaches: the clamp below would otherwise
            // cut colours outside sRGB (a negative channel) over the whole
            // frame as soon as any border is on.
            if (all < 0.9999) { c = decodeDisplay(encodeDisplay(max(c, float3(0.0))) * all); }
        }
        if (grain.x > 0.0 && grain.z > 2.5) {
            // Film: smooth noise at three sizes, an octave apart. Hardness
            // moves the weight between the finest and the coarsest, which is
            // what tilts the spectrum (Silver Efex, same strength: 0.60
            // neighbour correlation soft, 0.27 hard). The sum is scaled to a
            // standard deviation of 1 whatever the weights.
            //
            // The sizes are pixels of the file, as Silver Efex's are (its
            // grain is the same, pixel for pixel, on a 1.7 and a 27 megapixel
            // file; measured 2026-11-30): film.y is the middle octave's cell
            // there, and `out` what that comes to in this render. A render
            // smaller than the file keeps of each octave what a reduction
            // would: a cell that falls below one output pixel averages out
            // in proportion. At 100% every octave is there in full, also one
            // finer than a pixel, which is plain white noise.
            float scale = max(frame.z, 1e-3);
            float3 cells = float3(0.5, 1.0, 2.0) * max(film.y, 0.05);
            float3 out = cells * scale;
            float3 keep = min(min(out, float3(1.0)) / min(cells, float3(1.0)), float3(1.0));
            float2 shift = float2(frame.w, grain.w);
            float h = 0.5 + 0.5 * film.x;
            float3 w = float3(mix(0.1, 0.55, h), 0.6, mix(0.8, 0.35, h));
            float n = w.x * keep.x * valueNoise(pos / out.x + shift)
                + w.y * keep.y * valueNoise(pos / out.y + shift + 31.7)
                + w.z * keep.z * valueNoise(pos / out.z + shift + 71.3);
            n /= 0.41 * length(w);
            float3 d = encodeDisplay(c);
            float y = clamp(dot(d, float3(0.2126, 0.7152, 0.0722)), 0.0, 1.0);
            // Strongest in the middle, nothing at all in clipped black or
            // white (measured envelope: 58% at levels 32 and 224).
            float envelope = pow(max(4.0 * y * (1.0 - y), 0.0), 0.62);
            d += n * grain.x * 0.125 * envelope;
            c = decodeDisplay(d);
        } else if (grain.x > 0.0) {
            float scale = max(frame.z, 1e-3);
            float cell = grain.y * scale;
            // Below one output pixel the grain averages out, as it would in a
            // downscaled print: damp it rather than alias it.
            float damp = sqrt(min(cell, 1.0));
            float2 q = pos / max(cell, 1.0) + float2(frame.w, grain.w);
            float n;
            if (grain.z < 0.5) {
                n = (hash21(floor(q)) + hash21(floor(q) + 17.0) - 1.0) * 1.2;
            } else if (grain.z < 1.5) {
                n = valueNoise(q * 0.7) * 1.5;
            } else {
                float u = hash21(floor(q)) * 2.0 - 1.0;
                n = sign(u) * sqrt(abs(u)) * 1.1;
            }
            float3 d = encodeDisplay(c);
            float y = clamp(dot(d, float3(0.2126, 0.7152, 0.0722)), 0.0, 1.0);
            float midtones = 4.0 * y * (1.0 - y);
            d += n * grain.x * 0.12 * damp * (0.25 + 0.75 * midtones);
            c = decodeDisplay(d);
        }
        return float4(c, s.a);
    }

    // MARK: Monochrome

    // The structure family works on display-encoded luminance, on a copy of
    // the picture about 1400 pixels on its long edge (the "frame unit", so a
    // render at fit and one at 100% see the same scales). This makes that
    // copy's one channel.
    [[stitchable]] float4 structureLuma(sample_t s) {
        float y = encodeDisplay(float3(max(lum(s.rgb), 0.0))).x;
        return float4(y, y, y, 1.0);
    }

    // One direction of one level of an edge-avoiding smoothing (à trous, the
    // B3 spline's five taps). `a`, `b`, `d`, `e` are the picture itself moved
    // by −2, −1, +1 and +2 steps: a colour kernel fed with translated copies,
    // not a sampler kernel (docs/DEVELOP.md, "Kernel cache hazard"). A tap
    // counts in full while it differs from the centre by less than t.x and
    // not at all beyond t.y, so texture is averaged and an edge is not
    // crossed: beside a roofline the base stays the sky's own tone, and what
    // structure adds there is nothing.
    [[stitchable]] float4 edgeAwarePass(sample_t c, sample_t a, sample_t b, sample_t d, sample_t e, float2 t) {
        float y = c.r;
        // A tap counts only as much as its mirror image does. A pixel in the
        // slope of a soft edge has one side within reach and one beyond; left
        // to average with the near side alone it is drawn towards it, and
        // the detail that leaves behind points the wrong way (the gradient
        // reversal of bilateral filters: the edge came out softer, measured
        // +40 levels on the dark flank of a 20|235 edge two pixels wide).
        // In pairs, such a pixel is simply left as it is.
        float outer = 0.0625 * (1.0 - smoothstep(t.x, t.y, max(abs(a.r - y), abs(e.r - y))));
        float inner = 0.25 * (1.0 - smoothstep(t.x, t.y, max(abs(b.r - y), abs(d.r - y))));
        float v = (0.375 * y + outer * (a.r + e.r) + inner * (b.r + d.r)) / (0.375 + 2.0 * (outer + inner));
        return float4(v, v, v, 1.0);
    }

    // The three bases the apply reads, in one picture's three channels, so
    // one cached stage stands where three would: every cached stage keeps a
    // surface for each region it is asked for, and a process may hold 16,384.
    [[stitchable]] float4 structurePack(sample_t top, sample_t f0, sample_t f1) {
        return float4(top.r, f0.r, f1.r, 1.0);
    }

    // The base smoothed where the picture is smooth, following the picture's
    // own edges elsewhere (a guided filter, in three steps with a blur
    // between each). The cascade's taps are far apart at its wide levels, so
    // beside a step that counts partly as an edge its base changes in stairs,
    // one at each tap's distance from the step: lines of up to 19 levels in a
    // flat area at +100 (measured 2026-11-30; Silver Efex's are under 1).
    //
    // Within a small window the base is taken as a·picture + b. Where the
    // picture is flat or mere texture a is 0 and the base becomes its own
    // local mean (the stairs go); at an edge the base holds, a is 1 and the
    // edge stays where it is. Everything is measured from a wide blur of the
    // picture (`wide`), so the products are of small numbers: a half float
    // holds a variance of a few levels squared next to 0.25 no better than
    // to 2 parts in 10,000, which is the size of the thing itself.
    //
    // Step 1, which = 0: (picture − wide, base − wide, their product);
    // which = 1: the picture's part squared, in a picture of its own, since
    // the fourth channel is the coverage and a blur weighs by it.
    [[stitchable]] float4 structureMoments(sample_t y, sample_t top, sample_t wide, float which) {
        float i = y.r - wide.r;
        float p = top.r - wide.r;
        return which < 0.5 ? float4(i, p, i * p, 1.0) : float4(i * i, 0.0, 0.0, 1.0);
    }

    // Step 2, from the blurred moments: a and b. noise is the variance below
    // which the picture counts as flat.
    [[stitchable]] float4 structureCoefficients(sample_t m, sample_t square, float noise) {
        float a = (m.b - m.r * m.g) / (max(square.r - m.r * m.r, 0.0) + noise);
        return float4(a, m.g - a * m.r, 0.0, 1.0);
    }

    // Step 3, from the blurred a and b: the base.
    [[stitchable]] float4 structureSmooth(sample_t y, sample_t wide, sample_t ab) {
        float v = wide.r + ab.r * (y.r - wide.r) + ab.g;
        return float4(v, v, v, 1.0);
    }

    // Structure and Fine Structure, added to the picture in display encoding
    // (equal steps there are equal to the eye, and what is added averages
    // out, so the mean brightness holds).
    //
    // `before` is the picture as it left the optics (the detail added is its
    // detail, see `DevelopEngine.structure`); where no stage ran in between
    // it is `s` itself.
    // `w` is the frame-unit copy's luminance and `base` its edge-avoiding
    // base at structure's widest scale; `fineBases` holds the two bases Fine
    // Structure's band lies between (red and green), made on a copy of its
    // own whose levels are pixels of the file. All scaled up to the picture.
    // zones = (shadows, midtones, highlights, master), each −1…1.
    // q = (fine −1…1, 0, 0, 0).
    //
    // Structure is everything between the picture and `top`: one gain from
    // the finest texture to the widest scale (measured against Silver Efex,
    // 2026-11-30: ×2.5 at +100 from 2 to 216 px of a 1400 px frame, ×0.5 at
    // −100). The part finer than the copy can carry (y − w) is a plain
    // difference, so it is limited: an edge moves by at most 0.04 of the
    // scale per unit gain there, and only within a frame unit of itself.
    //
    // The tonal ranges are read from the base, not the pixel, so a grain of
    // noise in a shadow is still "shadow". Their weights are bells, fitted
    // to the measured reach of each slider (its own range in full, a quarter
    // to a third of the next one).
    [[stitchable]] float4 structureApply(sample_t s, sample_t before, sample_t w, sample_t base,
                                         sample_t fineBases, float4 zones, float4 q) {
        float top = base.r;
        float f0 = fineBases.r;
        float f1 = fineBases.g;
        float3 c = s.rgb;
        float l = lum(c);
        if (l < 1e-5) { return s; }
        float y = encodeDisplay(float3(l)).x;
        float sub = encodeDisplay(float3(max(lum(before.rgb), 0.0))).x - w.r;
        float e = sub / 0.08;
        float detail = sub / (1.0 + e * e) + (w.r - top);
        float zone = clamp(top, 0.0, 1.0);
        float shadows = exp(-pow(zone / 0.30, 1.6));
        float highlights = exp(-pow((1.0 - zone) / 0.28, 1.6));
        float m = (zone - 0.5) / 0.27;
        float midtones = exp(-m * m);
        float amount = zones.w + zones.x * shadows + zones.y * midtones + zones.z * highlights;
        // Up, +1 is ×2.5; down, −1 is ×0.5, and never past all of it gone
        // (beyond that the texture would come back inverted).
        float gain = amount > 0.0 ? min(1.5 * amount, 4.5) : max(0.5 * amount, -1.0);
        float fine = q.x > 0.0 ? 1.3 * q.x : 0.3 * q.x;
        float ny = max(y + gain * detail + fine * (f0 - f1), 0.0);
        return float4(c * (decodeDisplay(float3(ny)).x / l), s.a);
    }

    // A curve through nine evenly spaced knots on 0…1 whose ends are zero:
    // a and b hold the seven in between.
    static float knots(float4 a, float4 b, float t) {
        float v[9] = { 0.0, a.x, a.y, a.z, a.w, b.x, b.y, b.z, 0.0 };
        float x = clamp(t, 0.0, 1.0) * 8.0;
        int i = min(int(x), 7);
        return mix(v[i], v[i + 1], x - float(i));
    }

    // The picture as it is. Applied with a region-of-interest callback that
    // always answers "the whole picture", this is a wall across the graph:
    // whatever region is drawn below it, everything above is worked out once,
    // over its full extent (see `DevelopEngine.structure`). A warp, because
    // a colour kernel's callback was not honoured for this.
    [[stitchable]] float2 wholeFrame(coreimage::destination dest) {
        return dest.coord();
    }

    // The picture continued past its border as its own mirror image, up to
    // one picture's width on each side. bounds = (min x, min y, max x, max y).
    [[stitchable]] float2 mirrorBorder(float4 bounds, coreimage::destination dest) {
        float2 size = bounds.zw - bounds.xy;
        float2 u = abs(dest.coord() - bounds.xy);
        u = size - abs(size - u);
        return clamp(bounds.xy + u, bounds.xy + 0.5, bounds.zw - 0.5);
    }

    // How far the small copy is from its own blur, squared: blurred, the
    // measure of an edge nearby that `adaptiveTone` reads.
    [[stitchable]] float4 adaptiveSpread(sample_t luma, sample_t near) {
        float d = luma.r - near.r;
        return float4(d * d, 0.0, 0.0, 1.0);
    }

    // The adaptive tone group (Dynamic Brightness, Amplify Whites, Amplify
    // Blacks, Soft Contrast) in one pass, on display luminance:
    //   y' = y + shift(t) + wideLocal(t) · (y − wide) + softShift(y) + narrowLocal(y) · (y − narrow)
    // `wide` and `narrow` are plain blurs of the picture's luminance, 18% and
    // 4.6% of its long edge. The four curves arrive as knots, already
    // summed over the sliders and scaled by them (`DevelopEngine.adaptiveTone`).
    // Plain blurs, not edge-aware ones: fitted to Silver Efex's renders, a
    // Gaussian beat every envelope and edge-avoiding base tried, and the
    // local gains fall to zero at black and white, which is what keeps a
    // halo off a hard edge.
    //
    // t is the tone the brightness curves are read at: the pixel's own, with
    // its fine texture taken out (`near`, a blur of 0.3% of the long edge).
    // Read at y itself, a falling stretch of a curve would flatten the
    // texture riding on a tone, which is what these tools are there not to
    // do. Beside an edge the pixel's own tone is used.
    //
    // "Beside an edge" is read from `spread`: how much the small copy
    // differs from its own blur around here, squared and blurred twice as
    // wide as `near`. It is large for further than an edge's blur reaches
    // and nothing in texture: under `limit` (as a difference) it is texture,
    // from 2.5 × `limit` an edge. (Until 2026-11-30 the pixel's own
    // |near − y| decided.
    // In the tail of an edge's blur that is still under any limit that lets
    // texture pass, so there the curves were read up to 19 levels off and
    // drew a line 8 px inside a hard edge, 13 to 14 levels strong at +100.)
    // Soft Contrast's curve is read at y: its S is meant to steepen texture.
    [[stitchable]] float4 adaptiveTone(sample_t s, sample_t wide, sample_t narrow, sample_t near, sample_t spread,
                                       float4 s0, float4 s1, float4 w0, float4 w1,
                                       float4 c0, float4 c1, float4 n0, float4 n1, float limit) {
        float3 c = s.rgb;
        float l = lum(c);
        if (l < 1e-5) { return s; }
        float y = encodeDisplay(float3(l)).x;
        float d = near.r - y;
        float t = y + d * (1.0 - smoothstep(limit * limit, 6.25 * limit * limit, spread.r));
        float ny = y + knots(s0, s1, t) + knots(w0, w1, t) * (y - wide.r)
            + knots(c0, c1, y) + knots(n0, n1, y) * (y - narrow.r);
        return float4(c * (decodeDisplay(float3(max(ny, 0.0))).x / l), s.a);
    }

    // Tonality Protection: a toe and a shoulder on display luminance.
    // `high` and `low` are 1 × 1 pictures: the brightest and the darkest tone
    // of the whole (softened, small) picture. p = (toe's knee, shoulder's
    // knee) in display terms, 0 and 1 for none.
    //
    // Above the shoulder's knee k, the range k…M (M the brightest tone, if it
    // lies beyond white) is bent into k…1 by 1 − (1 − t)^a with a = (M − k) /
    // (1 − k): slope 1 at the knee, so the join does not show, and M itself
    // lands on white. With nothing beyond white a is 1 and the curve is the
    // identity. The toe is its mirror image at black.
    [[stitchable]] float4 tonalityProtection(sample_t s, sample_t high, sample_t low, float2 p) {
        float3 c = s.rgb;
        float l = lum(c);
        float y = encodeDisplay(float3(l)).x;
        float top = max(encodeDisplay(float3(lum(high.rgb))).x, 1.0);
        float bottom = min(encodeDisplay(float3(lum(low.rgb))).x, 0.0);
        float ny = y;
        if (p.y < 1.0 && y > p.y && top > 1.0) {
            float a = (top - p.y) / (1.0 - p.y);
            float t = clamp((y - p.y) / (top - p.y), 0.0, 1.0);
            ny = p.y + (1.0 - p.y) * (1.0 - pow(1.0 - t, a));
        } else if (p.x > 0.0 && y < p.x && bottom < 0.0) {
            float a = (p.x - bottom) / p.x;
            float t = clamp((p.x - y) / (p.x - bottom), 0.0, 1.0);
            ny = p.x * pow(1.0 - t, a);
        }
        if (ny == y) { return s; }
        float nl = decodeDisplay(float3(ny)).x;
        // A tone at or below black has no colour to scale: it comes back grey.
        return float4(l > 1e-5 ? c * (nl / l) : float3(nl), s.a);
    }

    // tint = (silver Δa, silver Δb, paper Δa, paper Δb) in OKLab at full
    // weight; p = (pivot lightness, half width). Lightness is kept: a toning
    // changes the print's colour, not its tones. The silver's colour fades
    // out towards black (a print's deepest black holds little of it, and a
    // fixed chroma there is out of gamut); the paper's is strongest at white.
    [[stitchable]] float4 toning(sample_t s, float4 tint, float2 p) {
        float3 lab = toOKLab(s.rgb);
        float l = clamp(lab.x, 0.0, 1.0);
        float paper = smoothstep(p.x - p.y, p.x + p.y, l);
        float silver = (1.0 - paper) * smoothstep(0.0, 0.3, l);
        float2 ab = tint.xy * silver + tint.zw * paper * l;
        float3 o = fromOKLab(float3(lab.x, ab));
        // A tinted paper is a little darker than a white one: where the
        // tint would lift a channel past display white, the tone gives way,
        // not the tint (clipped, the lightest tones came out neutral again).
        float top = max(max(o.r, o.g), o.b);
        float was = max(max(s.r, s.g), s.b);
        if (top > 1.0 && was <= 1.0) { o /= top; }
        return float4(o, s.a);
    }

    }
    }
    """#
}
