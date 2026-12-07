import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation

/// A 256-bin histogram of a developed picture, as the display shows it:
/// display-encoded red, green, blue and luma.
///
/// Measured on the GPU from a proxy no larger than 512 px on its long edge
/// and read back as 4 KB, so it can follow a slider drag.
public struct Histogram: Sendable, Equatable {
    public static let bins = 256
    public var red: [Float]
    public var green: [Float]
    public var blue: [Float]
    public var luma: [Float]

    /// Fraction of pixels at the extremes, for clipping warnings.
    public var clippedShadows: Float { (red[0] + green[0] + blue[0]) / 3 }
    public var clippedHighlights: Float { (red[255] + green[255] + blue[255]) / 3 }
}

public struct HistogramProbe: Sendable {
    let kernels: KernelLibrary
    let context: CIContext

    public init(context: CIContext, kernels: KernelLibrary = .shared) {
        self.context = context
        self.kernels = kernels
    }

    public func measure(_ image: CIImage) -> Histogram? {
        let extent = image.extent
        guard extent.width >= 1, extent.height >= 1 else { return nil }
        var proxy = image
        let long = max(extent.width, extent.height)
        if long > 512 {
            let factor = 512 / long
            proxy = image.transformed(by: .init(scaleX: factor, y: factor))
        }
        guard let encoded = kernels.histogramEncode.apply(extent: proxy.extent, arguments: [proxy]) else { return nil }

        let filter = CIFilter.areaHistogram()
        filter.inputImage = encoded
        filter.extent = encoded.extent
        filter.count = Histogram.bins
        // Bins hold the fraction of pixels, not counts.
        filter.scale = 1
        guard let output = filter.outputImage else { return nil }

        var bins = [Float](repeating: 0, count: Histogram.bins * 4)
        bins.withUnsafeMutableBytes { buffer in
            guard let base = buffer.baseAddress else { return }
            context.render(output, toBitmap: base, rowBytes: Histogram.bins * 16,
                           bounds: CGRect(x: 0, y: 0, width: Histogram.bins, height: 1),
                           format: .RGBAf, colorSpace: nil)
        }
        func channel(_ c: Int) -> [Float] { stride(from: c, to: bins.count, by: 4).map { bins[$0] } }
        return Histogram(red: channel(0), green: channel(1), blue: channel(2), luma: channel(3))
    }
}
