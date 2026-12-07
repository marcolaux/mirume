import CoreImage
import CoreImage.CIFilterBuiltins
import Foundation

extension CIImage {
    /// This picture Lanczos-resampled by `scale`, cropped to `size` from the
    /// origin. Expects an image whose extent starts at the origin.
    ///
    /// The edges are extended before the resample. Lanczos reads a few pixels
    /// past the border, and on an unclamped image those are transparent: the
    /// outer row and column came back partly transparent and, once made
    /// opaque, dark — a one-pixel frame on every resized export (measured
    /// 2026-11-16 on a flat (204, 127, 51) field: edges 191–200, an enlarged
    /// corner 180), with a ringing row where the crop trimmed a half row.
    func lanczosResampled(by scale: Double, to size: CGSize) -> CIImage {
        let filter = CIFilter.lanczosScaleTransform()
        filter.inputImage = clampedToExtent()
        filter.scale = Float(scale)
        filter.aspectRatio = 1
        guard let output = filter.outputImage else { return self }
        return output.cropped(to: CGRect(origin: .zero, size: size))
    }

    /// The whole-pixel size this picture has at `scale`, never below 1 × 1.
    func scaledPixelSize(_ scale: Double) -> CGSize {
        CGSize(width: max(1, (extent.width * scale).rounded()),
               height: max(1, (extent.height * scale).rounded()))
    }
}
