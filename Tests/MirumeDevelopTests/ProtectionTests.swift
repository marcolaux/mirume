import CoreImage
import Foundation
import MirumeCore
import Testing
@testable import MirumeDevelop

@Suite("Tonality Protection")
struct ProtectionTests {
    let helper = DetailOpticsTests()

    /// A display-linear ramp, 0…255 across, on 256 × 64.
    var ramp: CIImage {
        helper.make(256, 64) { x, _ in
            let l = StructureTests.linear(Double(x))
            return SIMD3(l, l, l)
        }
    }
    func levels(_ p: DetailOpticsTests.Pixels) -> [Double] { (0..<256).map { StructureTests.level(p.luma($0, 32)) } }

    @Test("With nothing beyond black or white, protection changes nothing")
    func identity() {
        let plain = levels(helper.render(ramp) { _ in })
        let protected = levels(helper.render(ramp) { $0.protection = .init(shadows: 100, highlights: 100) })
        for (a, b) in zip(plain, protected) { #expect(abs(a - b) < 0.2) }
    }

    @Test("The shoulder brings what exposure pushed above white back inside, and leaves the rest")
    func shoulder() {
        // +1 EV: everything above about 186 is over white.
        let pushed = levels(helper.render(ramp) { $0.exposure = .init(); $0.exposure?.exposure = 1 })
        let out = levels(helper.render(ramp) {
            $0.exposure = .init(); $0.exposure?.exposure = 1
            $0.protection = .init(highlights: 100)
        })
        #expect(pushed[250] > 300)
        let knee = 255 * (1 - DevelopEngine.protectionReach)
        for x in 0..<256 {
            if pushed[x] < knee - 1 { #expect(abs(out[x] - pushed[x]) < 0.3, "below the knee at \(x)") }
            #expect(out[x] < 256, "\(x): \(out[x])")
            if x > 0 { #expect(out[x] >= out[x - 1] - 0.05, "monotone at \(x)") }
        }
        // The tones that were clipped are distinct again.
        #expect(out[250] - out[200] > 8, "\(out[200]) … \(out[250])")
        #expect(out[250] > 245)
        // Half the slider, half the reach: more of the scale untouched.
        let half = levels(helper.render(ramp) {
            $0.exposure = .init(); $0.exposure?.exposure = 1
            $0.protection = .init(highlights: 50)
        })
        let x = pushed.firstIndex { $0 > 255 * 0.7 } ?? 0
        #expect(abs(half[x] - pushed[x]) < 0.3)
        #expect(out[x] < pushed[x] - 1)
    }

    @Test("The toe brings back what a levels black point cut off; without it the cut stays")
    func toe() {
        func cut(_ r: inout EditRecipe) { r.levels = .init(); r.levels?.rgb.inputBlack = 0.2 }
        let clipped = levels(helper.render(ramp) { cut(&$0) })
        let out = levels(helper.render(ramp) { cut(&$0); $0.protection = .init(shadows: 100) })
        #expect(clipped[40] < 0.5 && clipped[10] < 0.5)
        #expect(out[40] - out[10] > 3, "\(out[10]) … \(out[40])")
        for x in 1..<256 { #expect(out[x] >= out[x - 1] - 0.05 && out[x] > -0.5, "\(x): \(out[x])") }
        let knee = 255 * DevelopEngine.protectionReach
        for x in 0..<256 where clipped[x] > knee + 1 { #expect(abs(out[x] - clipped[x]) < 0.3, "above the knee at \(x)") }
        // The white end is as it was: only the asked-for end stops clipping.
        #expect(abs(out[255] - clipped[255]) < 0.3)
    }

    @Test("Round trip and tool list")
    func recipe() throws {
        var recipe = EditRecipe()
        recipe.protection = .init(shadows: 30, highlights: 60)
        #expect(recipe.tools == [.protection])
        #expect(try EditRecipe.decode(recipe.encoded()) == recipe)
        recipe.protection = .init()
        #expect(recipe.normalized.protection == nil)
        #expect(!EditRecipe.Tool.layerTools.contains(.protection))
        #expect(try EditRecipe.decode(Data(#"{"schema":1,"protection":{"highlights":40}}"#.utf8)).protection?.shadows == 0)
    }

    @Test("A colour past white in one channel is not a tone past white")
    func colourExtremes() {
        // White beside a saturated yellow, under Contrast +100: the yellow's red and green go past
        // white, no tone does. The channels' extremes taken for the brightest tone made Highlights
        // darken the white (255 to 241 on the measuring chart, 2026-11-30).
        let image = helper.make(256, 64) { x, _ in
            x < 128 ? SIMD3(1, 1, 1) : SIMD3(1, 1, 0)
        }
        let contrast: (inout EditRecipe) -> Void = { $0.exposure = .init(); $0.exposure?.contrast = 100 }
        let plain = helper.render(image, contrast)
        let protected = helper.render(image) { contrast(&$0); $0.protection = .init(shadows: 100, highlights: 100) }
        let white = StructureTests.level(plain.luma(40, 32)), kept = StructureTests.level(protected.luma(40, 32))
        #expect(abs(kept - white) < 1, "white \(white) became \(kept)")
    }
}
