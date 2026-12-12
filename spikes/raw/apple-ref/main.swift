// Apple's RAW engine as the reference for the LibRaw comparison.
//
// apple-ref <raw file>
//
// Renders the file with CIRAWFilter at full resolution into scene-linear
// Rec.2020, half float RGBA, with the looks that LibRaw lacks switched off:
// no lens correction, no boost (linear response), no local tone mapping, no
// gamut mapping, and no shadow, highlight, contrast, detail or noise shaping. As-shot white balance. Writes width and height (u32 LE),
// then the pixels, to stdout; one timing line to stderr. Reads the file only;
// writes nothing to disk.
import CoreImage
import Foundation

let args = CommandLine.arguments
guard args.count == 2 else {
    FileHandle.standardError.write("usage: apple-ref <raw file>\n".data(using: .utf8)!)
    exit(64)
}
let url = URL(fileURLWithPath: args[1])
let started = Date()
guard let filter = CIRAWFilter(imageURL: url) else { exit(2) }
filter.isLensCorrectionEnabled = false
filter.boostAmount = 0
filter.localToneMapAmount = 0
filter.isGamutMappingEnabled = false
// Everything else that shapes tone or detail, off as well, so both sides are a
// plain linear rendering: shadow lift, highlight recovery, contrast, detail,
// sharpening and noise reduction.
filter.shadowBias = 0
filter.boostShadowAmount = 0
filter.extendedDynamicRangeAmount = 0
if filter.isHighlightRecoverySupported { filter.isHighlightRecoveryEnabled = false }
if filter.isContrastSupported { filter.contrastAmount = 0 }
if filter.isDetailSupported { filter.detailAmount = 0 }
if filter.isSharpnessSupported { filter.sharpnessAmount = 0 }
if filter.isLuminanceNoiseReductionSupported { filter.luminanceNoiseReductionAmount = 0 }
if filter.isColorNoiseReductionSupported { filter.colorNoiseReductionAmount = 0 }
if filter.isMoireReductionSupported { filter.moireReductionAmount = 0 }
if filter.isDespeckleSupported { filter.despeckleAmount = 0 }
guard let image = filter.outputImage else { exit(3) }
let opened = Date()

let space = CGColorSpace(name: CGColorSpace.extendedLinearITUR_2020)!
let context = CIContext(options: [.workingColorSpace: space, .cacheIntermediates: false])
let extent = image.extent.integral
let width = Int(extent.width)
let height = Int(extent.height)
let rowBytes = width * 8
var pixels = [UInt8](repeating: 0, count: rowBytes * height)
pixels.withUnsafeMutableBytes { buffer in
    context.render(
        image, toBitmap: buffer.baseAddress!, rowBytes: rowBytes, bounds: extent,
        format: .RGBAh, colorSpace: space)
}
let rendered = Date()

var header = [UInt32(width).littleEndian, UInt32(height).littleEndian]
let out = FileHandle.standardOutput
out.write(Data(bytes: &header, count: 8))
out.write(Data(pixels))
let ms = { (a: Date, b: Date) in String(format: "%.1f", b.timeIntervalSince(a) * 1000) }
FileHandle.standardError.write(
    "apple open_ms=\(ms(started, opened)) render_ms=\(ms(opened, rendered)) size=\(width)x\(height) neutral_temp=\(Int(filter.neutralTemperature)) tint=\(Int(filter.neutralTint))\n"
        .data(using: .utf8)!)
