import CoreImage
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

/// The eyedropper against synthetic grey cards under a known cast.
@Suite("White balance picker")
struct WhiteBalancePickerTests {
    static let linear = CGColorSpace(name: CGColorSpace.extendedLinearSRGB)
    static let context = CIContext(options: [.workingColorSpace: linear as Any, .cacheIntermediates: false])

    /// Left half a grey card under the cast, right half a saturated red that
    /// must not influence a pick on the left.
    func card(_ r: Float, _ g: Float, _ b: Float, size: Int = 64) -> CIImage {
        var pixels = [Float]()
        pixels.reserveCapacity(size * size * 4)
        for _ in 0..<size {
            for x in 0..<size {
                pixels += x < size / 2 ? [r, g, b, 1] : [0.6, 0.05, 0.05, 1]
            }
        }
        let data = pixels.withUnsafeBufferPointer { Data(buffer: $0) }
        return CIImage(bitmapData: data, bytesPerRow: size * 16,
                       size: CGSize(width: size, height: size), format: .RGBAf, colorSpace: Self.linear)
    }

    func neutralError(after balance: EditRecipe.WhiteBalance, source: DevelopSource, at point: CGPoint) -> SIMD2<Double>? {
        var recipe = EditRecipe()
        recipe.whiteBalance = balance
        let image = DevelopEngine().render(source, recipe: recipe, scale: 1).image
        let area = CGRect(x: point.x - 2, y: point.y - 2, width: 4, height: 4)
        return WhiteBalancePicker.average(image, in: area, context: Self.context).flatMap(WhiteBalancePicker.error)
    }

    @Test("A warm cast is picked back to grey", arguments: [
        SIMD3<Float>(0.24, 0.18, 0.12), // warm
        SIMD3<Float>(0.14, 0.18, 0.24), // cool
        SIMD3<Float>(0.20, 0.15, 0.20), // magenta
    ])
    func picksNeutral(cast: SIMD3<Float>) throws {
        let source = DevelopSource(stillImage: card(cast.x, cast.y, cast.z))
        let point = CGPoint(x: 16, y: 32)
        let before = try #require(neutralError(after: .init(), source: source, at: point))
        let picked = try #require(WhiteBalancePicker.neutral(at: point, source: source, recipe: EditRecipe(),
                                                             context: Self.context))
        let after = try #require(neutralError(after: picked, source: source, at: point))
        #expect(abs(after.x) < 0.02 && abs(after.y) < 0.02, "before \(before), after \(after), picked \(picked)")
        #expect(abs(after.x) + abs(after.y) < (abs(before.x) + abs(before.y)) / 5)
    }

    @Test("A black area gives no answer rather than a wild one")
    func blackIsNil() {
        let source = DevelopSource(stillImage: card(0, 0, 0))
        #expect(WhiteBalancePicker.neutral(at: CGPoint(x: 16, y: 32), source: source, recipe: EditRecipe(),
                                           context: Self.context) == nil)
    }
}
