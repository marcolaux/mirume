import CoreImage
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

@Suite("Face masks")
struct FaceMaskStoreTests {
    static let context = CIContext(options: [.cacheIntermediates: false])

    /// A face in the middle of the frame, outlines normalised, top-left.
    let face = FaceMaskStore.Face(
        bounds: CGRect(x: 0.35, y: 0.2, width: 0.3, height: 0.5),
        leftEye: [.init(x: 0.40, y: 0.38), .init(x: 0.44, y: 0.36), .init(x: 0.48, y: 0.38), .init(x: 0.44, y: 0.40)],
        rightEye: [.init(x: 0.52, y: 0.38), .init(x: 0.56, y: 0.36), .init(x: 0.60, y: 0.38), .init(x: 0.56, y: 0.40)],
        leftBrow: [.init(x: 0.40, y: 0.33), .init(x: 0.47, y: 0.32), .init(x: 0.47, y: 0.33)],
        rightBrow: [.init(x: 0.53, y: 0.33), .init(x: 0.60, y: 0.32), .init(x: 0.60, y: 0.33)],
        outerLips: [.init(x: 0.44, y: 0.58), .init(x: 0.50, y: 0.56), .init(x: 0.56, y: 0.58), .init(x: 0.50, y: 0.62)],
        innerLips: [.init(x: 0.46, y: 0.585), .init(x: 0.50, y: 0.58), .init(x: 0.54, y: 0.585), .init(x: 0.50, y: 0.6)],
        leftPupil: .init(x: 0.44, y: 0.38), rightPupil: .init(x: 0.56, y: 0.38))

    let frame = CGSize(width: 3000, height: 2000)

    func value(_ mask: CIImage, _ x: Double, _ y: Double) -> Float {
        var out = [Float](repeating: 0, count: 4)
        let px = (x * frame.width).rounded(.down), py = ((1 - y) * frame.height).rounded(.down)
        Self.context.render(mask, toBitmap: &out, rowBytes: 16, bounds: CGRect(x: px, y: py, width: 1, height: 1),
                            format: .RGBAf, colorSpace: nil)
        return out[0]
    }

    func draw(_ part: EditRecipe.FaceRegion.Part) -> CIImage {
        FaceMaskStore.draw(part, of: [face], size: CGSize(width: 1024, height: 683), frame: frame)
    }

    @Test("Eyes are the eyes, top-left coordinates, not mirrored")
    func eyes() {
        let mask = draw(.eyes)
        #expect(value(mask, 0.44, 0.38) > 0.8)
        #expect(value(mask, 0.56, 0.38) > 0.8)
        #expect(value(mask, 0.44, 0.62) < 0.05)
        #expect(value(mask, 0.5, 0.5) < 0.05)
    }

    @Test("Skin covers the cheeks but not the eyes or the mouth")
    func skin() {
        let mask = draw(.skin)
        #expect(value(mask, 0.40, 0.5) > 0.8)
        #expect(value(mask, 0.44, 0.38) < 0.3)
        #expect(value(mask, 0.50, 0.59) < 0.3)
        #expect(value(mask, 0.1, 0.1) < 0.05)
    }

    @Test("Teeth sit inside the lips; lips are the ring around them")
    func mouth() {
        #expect(value(draw(.teeth), 0.50, 0.59) > 0.5)
        let lips = draw(.lips)
        #expect(value(lips, 0.50, 0.57) > 0.4)
        #expect(value(lips, 0.50, 0.59) < 0.6)
    }
}
